# Code signing policy

Free code signing is intended to be provided by [SignPath.io](https://signpath.io/), using a free open-source certificate from the [SignPath Foundation](https://signpath.org/).

## Project roles

- **Committers and reviewers.** Maintainers with write access to the public Shear repository.
- **Approvers.** Maintainers authorized in SignPath to approve release signing requests after reviewing the GitHub Actions workflow run and commit SHA.

## Build and signing provenance

Signed release artifacts are produced exclusively by automated GitHub Actions workflows triggered from immutable version tags in the public Shear repository. No developer workstation private keys exist, and no locally compiled binaries or locally compiled media DLLs are submitted for signing.

Signed Windows artifacts include:

- `shear.exe`
- `shear_shell_ext.dll`
- Reproducibly built LGPL media DLLs (`avutil-61.dll`, `avcodec-63.dll`, `avformat-63.dll`, `avfilter-12.dll`, `swscale-10.dll`, `swresample-7.dll`, `libmpv-2.dll`) after passing the automated `shear-lgpl-verify` gate
- The Windows installer (`Shear-Setup-x64.exe`) and Windows 11 Explorer Sparse Package (`Shear-Shell.msix`; distributed only once code signing is enabled in the release workflow, because Windows AppX registration rejects unsigned packages)

## Privacy policy

Shear performs zero telemetry, zero analytics, and zero background network requests. The application operates fully offline on local media files.
