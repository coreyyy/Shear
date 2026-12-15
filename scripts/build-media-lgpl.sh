#!/usr/bin/env bash
set -euo pipefail

# Shear reproducible LGPL media stack build for Windows x86_64 (UCRT).
# Builds shared FFmpeg 9.1 (LGPL v2.1+) and libmpv 0.42.0 (-Dgpl=false, LGPL v3.0+ with Apache-2.0 shaderc).
# Runs identically on WSL 2 Debian/Ubuntu and GitHub Actions ubuntu-24.04.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
OUT_DIR="${1:-$REPO_ROOT/.local-media}"
WORK_DIR="${WORK_DIR:-/tmp/shear-media-lgpl}"
SRC_DIR="$WORK_DIR/src"
BLD_DIR="$WORK_DIR/build"
PREFIX="$WORK_DIR/prefix"
STAMPS="$WORK_DIR/stamps"
VENV="$WORK_DIR/venv"
TC_DIR="$WORK_DIR/llvm-mingw"
JOBS="$(nproc)"

# Pinned upstream release versions.
LLVM_MINGW_TAG="20261202"
LLVM_MINGW_TAR="llvm-mingw-${LLVM_MINGW_TAG}-ucrt-ubuntu-22.04-x86_64.tar.xz"
ZLIB_TAG="v1.4"
DAV1D_TAG="1.5.5"
ZIMG_TAG="release-3.0.6"
FFMPEG_VER="9.1"
FREETYPE_TAG="VER-2-15-0"
FRIBIDI_TAG="v1.0.18"
HARFBUZZ_TAG="15.2.0"
LIBASS_TAG="0.17.5"
SHADERC_TAG="v2026.5"
SPIRV_CROSS_TAG="vulkan-sdk-1.4.363.0"
LIBPLACEBO_TAG="v7.387.0"
MPV_TAG="v0.42.0"

mkdir -p "$SRC_DIR" "$BLD_DIR" "$PREFIX/lib/pkgconfig" "$STAMPS" "$OUT_DIR/bin" "$OUT_DIR/lib" "$OUT_DIR/include" "$OUT_DIR/licenses"

# 1. Python venv with modern Meson + Ninja + Jinja2
if [ ! -f "$STAMPS/venv.done" ]; then
    echo "==> Setting up Meson/Ninja/Jinja2 venv"
    python3 -m venv "$VENV"
    "$VENV/bin/pip" install -q --upgrade pip meson ninja jinja2
    touch "$STAMPS/venv.done"
fi
export PATH="$VENV/bin:$PATH"

# 2. Pinned llvm-mingw UCRT cross-toolchain (LLVM 23 + mingw-w64 UCRT)
if [ ! -f "$STAMPS/toolchain.done" ]; then
    echo "==> Downloading $LLVM_MINGW_TAR"
    mkdir -p "$TC_DIR"
    curl -fSL "https://github.com/mstorsjo/llvm-mingw/releases/download/${LLVM_MINGW_TAG}/${LLVM_MINGW_TAR}" \
        -o "$SRC_DIR/$LLVM_MINGW_TAR"
    tar -xf "$SRC_DIR/$LLVM_MINGW_TAR" -C "$TC_DIR" --strip-components=1
    touch "$STAMPS/toolchain.done"
fi
export PATH="$TC_DIR/bin:$PATH"

HOST="x86_64-w64-mingw32"
export CC="${HOST}-clang"
export CXX="${HOST}-clang++"
export AR="${HOST}-ar"
export RANLIB="${HOST}-ranlib"
export STRIP="${HOST}-strip"
export WINDRES="${HOST}-windres"
export DLLTOOL="${HOST}-dlltool"
export PKG_CONFIG="pkg-config"
export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig"
export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig"
export LIBRARY_PATH="$PREFIX/lib"

COMMON_CFLAGS="-O2 -I${PREFIX}/include"
COMMON_CXXFLAGS="-O2 -I${PREFIX}/include"

# Meson cross-file for x86_64-w64-mingw32 UCRT (static C++/unwind/winpthreads -> zero MinGW runtime DLLs)
CROSS_FILE="$WORK_DIR/mingw-x64.ini"
cat > "$CROSS_FILE" <<EOF
[binaries]
c = '${TC_DIR}/bin/${HOST}-clang'
cpp = '${TC_DIR}/bin/${HOST}-clang++'
ar = '${TC_DIR}/bin/${HOST}-ar'
strip = '${TC_DIR}/bin/${HOST}-strip'
windres = '${TC_DIR}/bin/${HOST}-windres'
pkg-config = 'pkg-config'
dlltool = '${TC_DIR}/bin/${HOST}-dlltool'

[built-in options]
c_args = ['-O2', '-I${PREFIX}/include']
cpp_args = ['-O2', '-I${PREFIX}/include']
c_link_args = ['-L${PREFIX}/lib', '-static-libgcc', '-static-libstdc++', '-Wl,-Bstatic', '-lc++', '-lunwind', '-lpthread', '-Wl,-Bdynamic']
cpp_link_args = ['-L${PREFIX}/lib', '-static-libgcc', '-static-libstdc++', '-Wl,-Bstatic', '-lc++', '-lunwind', '-lpthread', '-Wl,-Bdynamic']

[properties]
needs_exe_wrapper = true
pkg_config_libdir = '${PREFIX}/lib/pkgconfig'

[host_machine]
system = 'windows'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
EOF

# CMake toolchain file for x86_64-w64-mingw32 UCRT
CMAKE_TC="$WORK_DIR/mingw-x64.cmake"
cat > "$CMAKE_TC" <<EOF
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
set(CMAKE_C_COMPILER "${TC_DIR}/bin/${HOST}-clang")
set(CMAKE_CXX_COMPILER "${TC_DIR}/bin/${HOST}-clang++")
set(CMAKE_RC_COMPILER "${TC_DIR}/bin/${HOST}-windres")
set(CMAKE_AR "${TC_DIR}/bin/${HOST}-ar")
set(CMAKE_RANLIB "${TC_DIR}/bin/${HOST}-ranlib")
set(CMAKE_FIND_ROOT_PATH "${PREFIX}")
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
set(CMAKE_PREFIX_PATH "${PREFIX}")
set(CMAKE_INSTALL_PREFIX "${PREFIX}")
EOF

clone_tag() {
    local url="$1" tag="$2" dest="$3" sub="${4:-no}"
    if [ ! -d "$dest" ]; then
        if [ "$sub" = "yes" ]; then
            git clone --depth 1 --branch "$tag" --recurse-submodules --shallow-submodules "$url" "$dest"
        else
            git clone --depth 1 --branch "$tag" "$url" "$dest"
        fi
    fi
}

# 3. zlib (Zlib license, static)
if [ ! -f "$STAMPS/zlib.done" ]; then
    echo "==> Building zlib $ZLIB_TAG"
    clone_tag "https://github.com/madler/zlib.git" "$ZLIB_TAG" "$SRC_DIR/zlib"
    rm -rf "$BLD_DIR/zlib"
    cmake -S "$SRC_DIR/zlib" -B "$BLD_DIR/zlib" -G Ninja \
        -DCMAKE_TOOLCHAIN_FILE="$CMAKE_TC" \
        -DCMAKE_INSTALL_PREFIX="$PREFIX" \
        -DCMAKE_BUILD_TYPE=Release \
        -DZLIB_BUILD_TESTING=OFF \
        -DZLIB_BUILD_SHARED=OFF \
        -DZLIB_BUILD_STATIC=ON
    cmake --build "$BLD_DIR/zlib" -j"$JOBS"
    cmake --install "$BLD_DIR/zlib"
    if [ -f "$PREFIX/lib/libzs.a" ] && [ ! -f "$PREFIX/lib/libz.a" ]; then
        cp "$PREFIX/lib/libzs.a" "$PREFIX/lib/libz.a"
    fi
    cp "$SRC_DIR/zlib/LICENSE" "$OUT_DIR/licenses/LICENSE-zlib.txt"
    touch "$STAMPS/zlib.done"
fi

# 4. dav1d (BSD-2-Clause, static, software AV1 decoder)
if [ ! -f "$STAMPS/dav1d.done" ]; then
    echo "==> Building dav1d $DAV1D_TAG"
    clone_tag "https://code.videolan.org/videolan/dav1d.git" "$DAV1D_TAG" "$SRC_DIR/dav1d"
    rm -rf "$BLD_DIR/dav1d"
    meson setup "$BLD_DIR/dav1d" "$SRC_DIR/dav1d" \
        --cross-file "$CROSS_FILE" \
        --prefix="$PREFIX" \
        --buildtype=release \
        --default-library=static \
        -Denable_tools=false \
        -Denable_tests=false \
        -Denable_examples=false
    ninja -C "$BLD_DIR/dav1d" -j"$JOBS" install
    cp "$SRC_DIR/dav1d/COPYING" "$OUT_DIR/licenses/LICENSE-dav1d.txt"
    touch "$STAMPS/dav1d.done"
fi

# 5. zimg (WTFPL, static, HDR->SDR zscale tone-mapping for thumbnails)
if [ ! -f "$STAMPS/zimg.done" ]; then
    echo "==> Building zimg $ZIMG_TAG"
    clone_tag "https://github.com/sekrit-twc/zimg.git" "$ZIMG_TAG" "$SRC_DIR/zimg" yes
    cd "$SRC_DIR/zimg"
    [ -f configure ] || ./autogen.sh
    rm -rf "$BLD_DIR/zimg" && mkdir -p "$BLD_DIR/zimg"
    cd "$BLD_DIR/zimg"
    CFLAGS="$COMMON_CFLAGS" CXXFLAGS="$COMMON_CXXFLAGS -include exception" \
        "$SRC_DIR/zimg/configure" \
        --host="$HOST" \
        --prefix="$PREFIX" \
        --enable-static --disable-shared
    make -j"$JOBS" install
    cp "$SRC_DIR/zimg/COPYING" "$OUT_DIR/licenses/LICENSE-zimg.txt"
    touch "$STAMPS/zimg.done"
fi

# 6. FFmpeg 9.1 (LGPL v2.1+ shared DLLs shared by libmpv and Shear)
if [ ! -f "$STAMPS/ffmpeg.done" ]; then
    echo "==> Downloading and building FFmpeg $FFMPEG_VER (LGPL v2.1+ shared)"
    FF_TAR="ffmpeg-${FFMPEG_VER}.tar.xz"
    if [ ! -f "$SRC_DIR/$FF_TAR" ]; then
        curl -fSL "https://ffmpeg.org/releases/${FF_TAR}" -o "$SRC_DIR/$FF_TAR"
    fi
    if [ ! -d "$SRC_DIR/ffmpeg-${FFMPEG_VER}" ]; then
        tar -xf "$SRC_DIR/$FF_TAR" -C "$SRC_DIR"
    fi
    rm -rf "$BLD_DIR/ffmpeg" && mkdir -p "$BLD_DIR/ffmpeg"
    cd "$BLD_DIR/ffmpeg"
    "$SRC_DIR/ffmpeg-${FFMPEG_VER}/configure" \
        --prefix="$PREFIX" \
        --arch=x86_64 \
        --target-os=mingw32 \
        --cross-prefix="${HOST}-" \
        --cc="$CC" \
        --cxx="$CXX" \
        --ar="$AR" \
        --ranlib="$RANLIB" \
        --strip="$STRIP" \
        --nm="${HOST}-nm" \
        --pkg-config="pkg-config" \
        --pkg-config-flags="--static" \
        --enable-cross-compile \
        --enable-shared \
        --disable-static \
        --disable-gpl \
        --disable-version3 \
        --disable-nonfree \
        --disable-programs \
        --disable-doc \
        --disable-debug \
        --disable-avdevice \
        --enable-w32threads \
        --disable-pthreads \
        --enable-d3d11va \
        --enable-d3d12va \
        --enable-dxva2 \
        --enable-zlib \
        --enable-libdav1d \
        --enable-libzimg \
        --extra-cflags="-O2 -I${PREFIX}/include" \
        --extra-cxxflags="-O2 -I${PREFIX}/include" \
        --extra-ldflags="-L${PREFIX}/lib -static-libgcc -static-libstdc++ -Wl,-Bstatic -lc++ -lunwind -Wl,-Bdynamic"
    make -j"$JOBS" install
    cp "$SRC_DIR/ffmpeg-${FFMPEG_VER}/COPYING.LGPLv2.1" "$OUT_DIR/licenses/LICENSE-ffmpeg-LGPLv2.1.txt"
    cp "$SRC_DIR/ffmpeg-${FFMPEG_VER}/COPYING.LGPLv3" "$OUT_DIR/licenses/LICENSE-LGPLv3.txt"
    cp "$SRC_DIR/ffmpeg-${FFMPEG_VER}/COPYING.GPLv3" "$OUT_DIR/licenses/LICENSE-GPLv3.txt"
    cp "$SRC_DIR/ffmpeg-${FFMPEG_VER}/LICENSE.md" "$OUT_DIR/licenses/LICENSE-ffmpeg.md"
    touch "$STAMPS/ffmpeg.done"
fi

# 7. freetype2 (FTL/BSD, static)
if [ ! -f "$STAMPS/freetype.done" ]; then
    echo "==> Building freetype $FREETYPE_TAG"
    clone_tag "https://gitlab.freedesktop.org/freetype/freetype.git" "$FREETYPE_TAG" "$SRC_DIR/freetype"
    rm -rf "$BLD_DIR/freetype"
    meson setup "$BLD_DIR/freetype" "$SRC_DIR/freetype" \
        --cross-file "$CROSS_FILE" \
        --prefix="$PREFIX" \
        --buildtype=release \
        --default-library=static \
        -Dzlib=enabled \
        -Dbzip2=disabled \
        -Dpng=disabled \
        -Dharfbuzz=disabled \
        -Dbrotli=disabled \
        -Dtests=disabled
    ninja -C "$BLD_DIR/freetype" -j"$JOBS" install
    cp "$SRC_DIR/freetype/LICENSE.TXT" "$OUT_DIR/licenses/LICENSE-freetype.txt"
    cp "$SRC_DIR/freetype/docs/FTL.TXT" "$OUT_DIR/licenses/LICENSE-freetype-FTL.txt"
    touch "$STAMPS/freetype.done"
fi

# 8. fribidi (LGPL v2.1+, static)
if [ ! -f "$STAMPS/fribidi.done" ]; then
    echo "==> Building fribidi $FRIBIDI_TAG"
    clone_tag "https://github.com/fribidi/fribidi.git" "$FRIBIDI_TAG" "$SRC_DIR/fribidi"
    rm -rf "$BLD_DIR/fribidi"
    meson setup "$BLD_DIR/fribidi" "$SRC_DIR/fribidi" \
        --cross-file "$CROSS_FILE" \
        --prefix="$PREFIX" \
        --buildtype=release \
        --default-library=static \
        -Ddocs=false \
        -Dbin=false \
        -Dtests=false
    ninja -C "$BLD_DIR/fribidi" -j"$JOBS" install
    cp "$SRC_DIR/fribidi/COPYING" "$OUT_DIR/licenses/LICENSE-fribidi-LGPLv2.1.txt"
    touch "$STAMPS/fribidi.done"
fi

# 9. harfbuzz (MIT, static)
if [ ! -f "$STAMPS/harfbuzz.done" ]; then
    echo "==> Building harfbuzz $HARFBUZZ_TAG"
    clone_tag "https://github.com/harfbuzz/harfbuzz.git" "$HARFBUZZ_TAG" "$SRC_DIR/harfbuzz"
    rm -rf "$BLD_DIR/harfbuzz"
    meson setup "$BLD_DIR/harfbuzz" "$SRC_DIR/harfbuzz" \
        --cross-file "$CROSS_FILE" \
        --prefix="$PREFIX" \
        --buildtype=release \
        --default-library=static \
        -Dfreetype=enabled \
        -Dglib=disabled \
        -Dgobject=disabled \
        -Dcairo=disabled \
        -Dicu=disabled \
        -Dtests=disabled \
        -Ddocs=disabled \
        -Dutilities=disabled \
        -Ddirectwrite=enabled
    ninja -C "$BLD_DIR/harfbuzz" -j"$JOBS" install
    cp "$SRC_DIR/harfbuzz/COPYING" "$OUT_DIR/licenses/LICENSE-harfbuzz-MIT.txt"
    touch "$STAMPS/harfbuzz.done"
fi

# 10. libass (ISC, static, native Windows DirectWrite font provider)
if [ ! -f "$STAMPS/libass.done" ]; then
    echo "==> Building libass $LIBASS_TAG"
    clone_tag "https://github.com/libass/libass.git" "$LIBASS_TAG" "$SRC_DIR/libass"
    rm -rf "$BLD_DIR/libass"
    meson setup "$BLD_DIR/libass" "$SRC_DIR/libass" \
        --cross-file "$CROSS_FILE" \
        --prefix="$PREFIX" \
        --buildtype=release \
        --default-library=static \
        -Ddirectwrite=enabled \
        -Dfontconfig=disabled \
        -Dlibunibreak=disabled \
        -Dtest=disabled \
        -Dcompare=disabled \
        -Dprofile=disabled
    ninja -C "$BLD_DIR/libass" -j"$JOBS" install
    cp "$SRC_DIR/libass/COPYING" "$OUT_DIR/licenses/LICENSE-libass-ISC.txt"
    touch "$STAMPS/libass.done"
fi

# 11. shaderc v2026.5 (Apache-2.0, static combined, required by mpv 0.42.0 HAVE_D3D11)
if [ ! -f "$STAMPS/shaderc.done" ]; then
    echo "==> Building shaderc $SHADERC_TAG (static combined)"
    clone_tag "https://github.com/google/shaderc.git" "$SHADERC_TAG" "$SRC_DIR/shaderc"
    (cd "$SRC_DIR/shaderc" && python3 utils/git-sync-deps)
    rm -rf "$BLD_DIR/shaderc"
    cmake -S "$SRC_DIR/shaderc" -B "$BLD_DIR/shaderc" -G Ninja \
        -DCMAKE_TOOLCHAIN_FILE="$CMAKE_TC" \
        -DCMAKE_INSTALL_PREFIX="$PREFIX" \
        -DCMAKE_BUILD_TYPE=Release \
        -DBUILD_SHARED_LIBS=OFF \
        -DSHADERC_SKIP_TESTS=ON \
        -DSHADERC_SKIP_EXAMPLES=ON \
        -DSHADERC_SKIP_EXECUTABLES=ON \
        -DSHADERC_SKIP_COPYRIGHT_CHECK=ON \
        -DSPIRV_SKIP_EXECUTABLES=ON \
        -DSPIRV_SKIP_TESTS=ON \
        -DENABLE_GLSLANG_BINARIES=OFF \
        -DENABLE_CTEST=OFF
    cmake --build "$BLD_DIR/shaderc" -j"$JOBS"
    cmake --install "$BLD_DIR/shaderc"
    cp "$PREFIX/lib/pkgconfig/shaderc_combined.pc" "$PREFIX/lib/pkgconfig/shaderc.pc"
    cp "$SRC_DIR/shaderc/LICENSE" "$OUT_DIR/licenses/LICENSE-shaderc-Apache2.txt"
    touch "$STAMPS/shaderc.done"
fi

# 12. SPIRV-Cross (MIT OR Apache-2.0, static)
if [ ! -f "$STAMPS/spirv_cross.done" ]; then
    echo "==> Building SPIRV-Cross $SPIRV_CROSS_TAG"
    clone_tag "https://github.com/KhronosGroup/SPIRV-Cross.git" "$SPIRV_CROSS_TAG" "$SRC_DIR/spirv-cross"
    rm -rf "$BLD_DIR/spirv-cross"
    cmake -S "$SRC_DIR/spirv-cross" -B "$BLD_DIR/spirv-cross" -G Ninja \
        -DCMAKE_TOOLCHAIN_FILE="$CMAKE_TC" \
        -DCMAKE_INSTALL_PREFIX="$PREFIX" \
        -DCMAKE_BUILD_TYPE=Release \
        -DSPIRV_CROSS_STATIC=ON \
        -DSPIRV_CROSS_SHARED=OFF \
        -DSPIRV_CROSS_CLI=OFF \
        -DSPIRV_CROSS_ENABLE_TESTS=OFF \
        -DSPIRV_CROSS_ENABLE_C_API=ON \
        -DSPIRV_CROSS_ENABLE_HLSL=ON \
        -DSPIRV_CROSS_ENABLE_GLSL=ON \
        -DSPIRV_CROSS_ENABLE_MSL=OFF \
        -DSPIRV_CROSS_ENABLE_CPP=OFF \
        -DSPIRV_CROSS_ENABLE_REFLECT=OFF \
        -DSPIRV_CROSS_ENABLE_UTIL=OFF
    cmake --build "$BLD_DIR/spirv-cross" -j"$JOBS"
    cmake --install "$BLD_DIR/spirv-cross"
    cat > "$PREFIX/lib/pkgconfig/spirv-cross-c-shared.pc" <<EOF
prefix=${PREFIX}
exec_prefix=\${prefix}
libdir=\${prefix}/lib
includedir=\${prefix}/include/spirv_cross

Name: spirv-cross-c-shared
Description: Static SPIRV-Cross C API for libplacebo D3D11 (MIT license)
Version: 1.4.363
Libs: -L\${libdir} -lspirv-cross-c -lspirv-cross-hlsl -lspirv-cross-glsl -lspirv-cross-core
Cflags: -I\${includedir}
EOF
    cp "$SRC_DIR/spirv-cross/LICENSE" "$OUT_DIR/licenses/LICENSE-spirv-cross-MIT.txt"
    touch "$STAMPS/spirv_cross.done"
fi

# 13. libplacebo v7.387.0 (LGPL v2.1+, static, D3D11 backend with shaderc + SPIRV-Cross)
if [ ! -f "$STAMPS/libplacebo-shaderc.done" ]; then
    echo "==> Building libplacebo $LIBPLACEBO_TAG (shaderc + d3d11)"
    clone_tag "https://code.videolan.org/videolan/libplacebo.git" "$LIBPLACEBO_TAG" "$SRC_DIR/libplacebo" yes
    rm -rf "$BLD_DIR/libplacebo"
    meson setup "$BLD_DIR/libplacebo" "$SRC_DIR/libplacebo" \
        --cross-file "$CROSS_FILE" \
        --prefix="$PREFIX" \
        --buildtype=release \
        --default-library=static \
        -Dprefer_static=true \
        -Dd3d11=enabled \
        -Dglslang=disabled \
        -Dshaderc=enabled \
        -Dvulkan=disabled \
        -Dopengl=disabled \
        -Dlcms=disabled \
        -Ddovi=enabled \
        -Dlibdovi=disabled \
        -Ddemos=false \
        -Dtests=false \
        -Dbench=false \
        -Dfuzz=false
    ninja -C "$BLD_DIR/libplacebo" -j"$JOBS" install
    cp "$SRC_DIR/libplacebo/LICENSE" "$OUT_DIR/licenses/LICENSE-libplacebo-LGPLv2.1.txt"
    touch "$STAMPS/libplacebo-shaderc.done"
fi

# 14. mpv v0.42.0 (-Dgpl=false, LGPL v3.0 combined with Apache-2.0 shaderc, dynamically linked to shared FFmpeg 9.1)
if [ ! -f "$STAMPS/mpv.done" ]; then
    echo "==> Building mpv $MPV_TAG (-Dgpl=false, d3d11 + shaderc + shared FFmpeg 9.1)"
    clone_tag "https://github.com/mpv-player/mpv.git" "$MPV_TAG" "$SRC_DIR/mpv"
    rm -rf "$BLD_DIR/mpv"
    meson setup "$BLD_DIR/mpv" "$SRC_DIR/mpv" \
        --cross-file "$CROSS_FILE" \
        --prefix="$PREFIX" \
        --buildtype=release \
        -Dgpl=false \
        -Dlibmpv=true \
        -Dcplayer=false \
        -Dtests=false \
        -Dwin32-threads=enabled \
        -Dd3d11=enabled \
        -Dd3d-hwaccel=enabled \
        -Ddirect3d=disabled \
        -Dwasapi=enabled \
        -Dlua=disabled \
        -Djavascript=disabled \
        -Drubberband=disabled \
        -Dzimg=enabled \
        -Dshaderc=enabled \
        -Dspirv-cross=enabled \
        -Dvulkan=disabled \
        -Dgl=disabled \
        -Dlcms2=disabled \
        -Duchardet=disabled \
        -Dlibarchive=disabled \
        -Dlibbluray=disabled \
        -Ddvdnav=disabled \
        -Dcdda=disabled \
        -Dvapoursynth=disabled \
        -Dzlib=enabled \
        -Dmanpage-build=disabled \
        -Dhtml-build=disabled \
        -Dpdf-build=disabled
    ninja -C "$BLD_DIR/mpv" -j"$JOBS" install
    cp "$SRC_DIR/mpv/LICENSE.LGPL" "$OUT_DIR/licenses/LICENSE-mpv-LGPLv2.1.txt"
    cp "$SRC_DIR/mpv/Copyright" "$OUT_DIR/licenses/Copyright-mpv.txt"
    touch "$STAMPS/mpv.done"
fi

# 15. Package dist/ (stripped DLLs, MSVC .lib import libs, headers, notices, manifest)
echo "==> Packaging dist/ to $OUT_DIR"
rm -f "$OUT_DIR/bin/"*.dll "$OUT_DIR/lib/"*.lib "$OUT_DIR/lib/"*.def
cp "$PREFIX/bin/"avutil-*.dll "$OUT_DIR/bin/"
cp "$PREFIX/bin/"avcodec-*.dll "$OUT_DIR/bin/"
cp "$PREFIX/bin/"avformat-*.dll "$OUT_DIR/bin/"
cp "$PREFIX/bin/"avfilter-*.dll "$OUT_DIR/bin/"
cp "$PREFIX/bin/"swscale-*.dll "$OUT_DIR/bin/"
cp "$PREFIX/bin/"swresample-*.dll "$OUT_DIR/bin/"
cp "$PREFIX/bin/libmpv-2.dll" "$OUT_DIR/bin/"

for dll in "$OUT_DIR/bin/"*.dll; do
    "$STRIP" --strip-unneeded "$dll"
done

# Ensure LGPL v3.0 and GPL v3.0 full texts are present even on incremental stamp reruns
if [ -f "$SRC_DIR/ffmpeg-${FFMPEG_VER}/COPYING.LGPLv3" ]; then
    cp "$SRC_DIR/ffmpeg-${FFMPEG_VER}/COPYING.LGPLv3" "$OUT_DIR/licenses/LICENSE-LGPLv3.txt"
fi
if [ -f "$SRC_DIR/ffmpeg-${FFMPEG_VER}/COPYING.GPLv3" ]; then
    cp "$SRC_DIR/ffmpeg-${FFMPEG_VER}/COPYING.GPLv3" "$OUT_DIR/licenses/LICENSE-GPLv3.txt"
fi
if [ -f "$SRC_DIR/freetype/docs/FTL.TXT" ]; then
    cp "$SRC_DIR/freetype/docs/FTL.TXT" "$OUT_DIR/licenses/LICENSE-freetype-FTL.txt"
fi

rm -rf "$OUT_DIR/include" && mkdir -p "$OUT_DIR/include"
cp -r "$PREFIX/include/libavutil" "$OUT_DIR/include/"
cp -r "$PREFIX/include/libavcodec" "$OUT_DIR/include/"
cp -r "$PREFIX/include/libavformat" "$OUT_DIR/include/"
cp -r "$PREFIX/include/libavfilter" "$OUT_DIR/include/"
cp -r "$PREFIX/include/libswscale" "$OUT_DIR/include/"
cp -r "$PREFIX/include/libswresample" "$OUT_DIR/include/"
cp -r "$PREFIX/include/mpv" "$OUT_DIR/include/"

cp "$PREFIX/bin/"*.lib "$OUT_DIR/lib/" 2>/dev/null || true
cp "$PREFIX/lib/"*.lib "$OUT_DIR/lib/" 2>/dev/null || true
if [ -f "$BLD_DIR/mpv/mpv.def" ]; then
    "$DLLTOOL" -m i386:x86-64 -d "$BLD_DIR/mpv/mpv.def" -l "$OUT_DIR/lib/libmpv-2.lib" -D libmpv-2.dll
fi

python3 - "$OUT_DIR" "$LLVM_MINGW_TAG" "$FFMPEG_VER" "$MPV_TAG" "$LIBPLACEBO_TAG" "$DAV1D_TAG" "$ZIMG_TAG" "$LIBASS_TAG" "$SHADERC_TAG" "$SPIRV_CROSS_TAG" <<'PY'
import json, os, hashlib, sys, glob
out_dir = sys.argv[1]
dlls = []
total = 0
for p in sorted(glob.glob(os.path.join(out_dir, "bin", "*.dll"))):
    sz = os.path.getsize(p)
    total += sz
    h = hashlib.sha256(open(p, "rb").read()).hexdigest()
    dlls.append({"name": os.path.basename(p), "bytes": sz, "mb": round(sz / (1024 * 1024), 2), "sha256": h})
manifest = {
    "toolchain": f"llvm-mingw-{sys.argv[2]}-ucrt-x86_64",
    "license_policy": {
        "ffmpeg_dlls": "LGPL-2.1-or-later (zero GPL, zero v3-only, zero nonfree)",
        "libmpv_dll": "LGPL-3.0-or-later (mpv -Dgpl=false + libplacebo LGPL-2.1+ + Apache-2.0 shaderc for D3D11)",
        "host_app_compatibility": "MIT OR Apache-2.0 via dynamic linking",
    },
    "versions": {
        "ffmpeg": sys.argv[3],
        "mpv": sys.argv[4],
        "libplacebo": sys.argv[5],
        "dav1d": sys.argv[6],
        "zimg": sys.argv[7],
        "libass": sys.argv[8],
        "shaderc": sys.argv[9],
        "spirv_cross": sys.argv[10],
    },
    "dlls": dlls,
    "total_bytes": total,
    "total_mb": round(total / (1024 * 1024), 2),
}
with open(os.path.join(out_dir, "manifest.json"), "w", encoding="utf-8") as f:
    json.dump(manifest, f, indent=2)
print(json.dumps(manifest, indent=2))
PY
echo "==> BUILD_COMPLETE"
