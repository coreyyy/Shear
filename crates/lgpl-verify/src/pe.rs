use std::collections::BTreeSet;
use std::fmt;

pub const REQUIRED_FFMPEG_DLLS: [&str; 6] = [
    "avutil-61.dll",
    "avcodec-63.dll",
    "avformat-63.dll",
    "avfilter-12.dll",
    "swscale-10.dll",
    "swresample-7.dll",
];

pub const REQUIRED_MPV_DLL: &str = "libmpv-2.dll";

const ALLOWED_WINDOWS_SYSTEM_DLLS: &[&str] = &[
    "advapi32.dll",
    "avrt.dll",
    "bcrypt.dll",
    "cfgmgr32.dll",
    "comctl32.dll",
    "comdlg32.dll",
    "crypt32.dll",
    "d3d11.dll",
    "d3d9.dll",
    "dwmapi.dll",
    "dwrite.dll",
    "dxgi.dll",
    "dxva2.dll",
    "gdi32.dll",
    "imm32.dll",
    "kernel32.dll",
    "mfplat.dll",
    "mmdevapi.dll",
    "msvcrt.dll",
    "ncrypt.dll",
    "ntdll.dll",
    "ole32.dll",
    "oleaut32.dll",
    "powrprof.dll",
    "propsys.dll",
    "rpcrt4.dll",
    "secur32.dll",
    "setupapi.dll",
    "shcore.dll",
    "shell32.dll",
    "shlwapi.dll",
    "ucrtbase.dll",
    "user32.dll",
    "userenv.dll",
    "uxtheme.dll",
    "version.dll",
    "winmm.dll",
    "ws2_32.dll",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeError {
    TooSmall,
    BadDosSignature,
    BadPeSignature,
    NotPe32Plus(u16),
    SectionTableOutOfBounds,
    UnmappedRva(u32),
    UnterminatedString(usize),
}

impl fmt::Display for PeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooSmall => write!(f, "file too small to contain PE32+ headers"),
            Self::BadDosSignature => write!(f, "missing MZ DOS signature"),
            Self::BadPeSignature => write!(f, "missing PE\\0\\0 signature"),
            Self::NotPe32Plus(magic) => {
                write!(f, "expected PE32+ magic 0x020B, found 0x{magic:04X}")
            }
            Self::SectionTableOutOfBounds => write!(f, "PE section headers exceed file length"),
            Self::UnmappedRva(rva) => {
                write!(f, "import RVA 0x{rva:08X} does not map to any section")
            }
            Self::UnterminatedString(off) => {
                write!(f, "unterminated import DLL string at offset {off}")
            }
        }
    }
}

impl std::error::Error for PeError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportAudit {
    pub dll_name: String,
    pub imports: Vec<String>,
    pub disallowed_imports: Vec<String>,
    pub missing_required_ffmpeg_imports: Vec<String>,
}

impl ImportAudit {
    pub fn passed(&self) -> bool {
        self.disallowed_imports.is_empty() && self.missing_required_ffmpeg_imports.is_empty()
    }
}

#[derive(Clone, Copy)]
struct Section {
    virtual_address: u32,
    virtual_size: u32,
    raw_size: u32,
    raw_ptr: u32,
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, PeError> {
    let slice = bytes.get(offset..offset + 2).ok_or(PeError::TooSmall)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, PeError> {
    let slice = bytes.get(offset..offset + 4).ok_or(PeError::TooSmall)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn rva_to_offset(rva: u32, sections: &[Section]) -> Result<usize, PeError> {
    for sec in sections {
        let span = sec.virtual_size.max(sec.raw_size);
        if rva >= sec.virtual_address && rva < sec.virtual_address.saturating_add(span) {
            let delta = rva - sec.virtual_address;
            if delta < sec.raw_size {
                return Ok((sec.raw_ptr as usize) + (delta as usize));
            }
        }
    }
    Err(PeError::UnmappedRva(rva))
}

fn read_cstr_ascii(bytes: &[u8], start: usize) -> Result<String, PeError> {
    let tail = bytes.get(start..).ok_or(PeError::TooSmall)?;
    let nul = tail
        .iter()
        .position(|&b| b == 0)
        .ok_or(PeError::UnterminatedString(start))?;
    Ok(String::from_utf8_lossy(&tail[..nul]).into_owned())
}

/// Parses the PE32+ import directory and returns sorted unique lowercase imported DLL names.
pub fn parse_pe64_imports(bytes: &[u8]) -> Result<Vec<String>, PeError> {
    if bytes.len() < 0x40 {
        return Err(PeError::TooSmall);
    }
    if &bytes[0..2] != b"MZ" {
        return Err(PeError::BadDosSignature);
    }

    let pe_off = read_u32(bytes, 0x3C)? as usize;
    let sig = bytes.get(pe_off..pe_off + 4).ok_or(PeError::TooSmall)?;
    if sig != b"PE\0\0" {
        return Err(PeError::BadPeSignature);
    }

    let coff_off = pe_off + 4;
    let num_sections = read_u16(bytes, coff_off + 2)? as usize;
    let opt_hdr_size = read_u16(bytes, coff_off + 16)? as usize;
    let opt_off = coff_off + 20;

    let magic = read_u16(bytes, opt_off)?;
    if magic != 0x020B {
        return Err(PeError::NotPe32Plus(magic));
    }

    // PE32+ optional header: NumberOfRvaAndSizes is at +108, DataDirectory starts at +112.
    // Entry 1 (Import Table) starts at +112 + 8 = +120.
    let num_dirs = read_u32(bytes, opt_off + 108)?;
    if num_dirs < 2 || opt_hdr_size < 128 {
        return Ok(Vec::new());
    }
    let import_rva = read_u32(bytes, opt_off + 120)?;
    let import_size = read_u32(bytes, opt_off + 124)?;
    if import_rva == 0 || import_size == 0 {
        return Ok(Vec::new());
    }

    let sec_table_off = opt_off + opt_hdr_size;
    let sec_table_end = sec_table_off
        .checked_add(num_sections.saturating_mul(40))
        .ok_or(PeError::SectionTableOutOfBounds)?;
    if sec_table_end > bytes.len() {
        return Err(PeError::SectionTableOutOfBounds);
    }

    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let base = sec_table_off + i * 40;
        sections.push(Section {
            virtual_size: read_u32(bytes, base + 8)?,
            virtual_address: read_u32(bytes, base + 12)?,
            raw_size: read_u32(bytes, base + 16)?,
            raw_ptr: read_u32(bytes, base + 20)?,
        });
    }

    let mut desc_off = rva_to_offset(import_rva, &sections)?;
    let mut unique = BTreeSet::new();
    loop {
        if desc_off + 20 > bytes.len() {
            return Err(PeError::TooSmall);
        }
        let orig_first_thunk = read_u32(bytes, desc_off)?;
        let time_date = read_u32(bytes, desc_off + 4)?;
        let forwarder = read_u32(bytes, desc_off + 8)?;
        let name_rva = read_u32(bytes, desc_off + 12)?;
        let first_thunk = read_u32(bytes, desc_off + 16)?;
        if orig_first_thunk == 0
            && time_date == 0
            && forwarder == 0
            && name_rva == 0
            && first_thunk == 0
        {
            break;
        }
        if name_rva != 0 {
            let name_off = rva_to_offset(name_rva, &sections)?;
            let name = read_cstr_ascii(bytes, name_off)?.to_ascii_lowercase();
            unique.insert(name);
        }
        desc_off += 20;
    }

    Ok(unique.into_iter().collect())
}

pub fn is_allowed_import(dll_lower: &str) -> bool {
    if ALLOWED_WINDOWS_SYSTEM_DLLS.contains(&dll_lower) {
        return true;
    }
    if REQUIRED_FFMPEG_DLLS.contains(&dll_lower) {
        return true;
    }
    dll_lower.starts_with("api-ms-win-") || dll_lower.starts_with("ext-ms-win-")
}

pub fn audit_imports(dll_name: &str, imports: Vec<String>) -> ImportAudit {
    let disallowed_imports = imports
        .iter()
        .filter(|name| !is_allowed_import(name))
        .cloned()
        .collect();

    let missing_required_ffmpeg_imports = if dll_name.eq_ignore_ascii_case(REQUIRED_MPV_DLL) {
        REQUIRED_FFMPEG_DLLS
            .iter()
            .filter(|req| !imports.iter().any(|imp| imp.eq_ignore_ascii_case(req)))
            .map(|s| (*s).to_owned())
            .collect()
    } else {
        Vec::new()
    };

    ImportAudit {
        dll_name: dll_name.to_owned(),
        imports,
        disallowed_imports,
        missing_required_ffmpeg_imports,
    }
}

#[cfg(test)]
pub(crate) fn build_minimal_pe64_with_imports(import_names: &[&str]) -> Vec<u8> {
    const IMAGE_SIZE: usize = 0x800;
    const DOS_LFANEW_OFFSET: usize = 0x3C;
    const PE_HEADER_OFFSET: usize = 0x80;
    const COFF_HEADER_OFFSET: usize = PE_HEADER_OFFSET + 4;
    const COFF_NUM_SECTIONS_OFFSET: usize = COFF_HEADER_OFFSET + 2;
    const COFF_OPT_HEADER_SIZE_OFFSET: usize = COFF_HEADER_OFFSET + 16;
    const OPT_HEADER_OFFSET: usize = PE_HEADER_OFFSET + 24;
    const OPT_HEADER_SIZE: usize = 240;
    const PE32_PLUS_MAGIC: u16 = 0x020B;
    const OPT_NUM_RVA_SIZES_OFFSET: usize = OPT_HEADER_OFFSET + 108;
    const OPT_IMPORT_DIR_RVA_OFFSET: usize = OPT_HEADER_OFFSET + 120;
    const OPT_IMPORT_DIR_SIZE_OFFSET: usize = OPT_HEADER_OFFSET + 124;
    const SECTION_TABLE_OFFSET: usize = OPT_HEADER_OFFSET + OPT_HEADER_SIZE;
    const IDATA_RVA: u32 = 0x1000;
    const IDATA_FILE_OFFSET: usize = 0x400;
    const IDATA_SIZE: u32 = 0x400;
    const IMPORT_DIR_SIZE: u32 = 0x100;
    const IMPORT_DESCRIPTOR_SIZE: usize = 20;
    const IMPORT_DESCRIPTOR_NAME_RVA_OFFSET: usize = 12;
    const IMPORT_STRINGS_OFFSET: usize = 0x500;

    let mut buf = vec![0u8; IMAGE_SIZE];
    buf[0..2].copy_from_slice(b"MZ");
    buf[DOS_LFANEW_OFFSET..DOS_LFANEW_OFFSET + 4]
        .copy_from_slice(&(PE_HEADER_OFFSET as u32).to_le_bytes());

    buf[PE_HEADER_OFFSET..PE_HEADER_OFFSET + 4].copy_from_slice(b"PE\0\0");
    buf[COFF_NUM_SECTIONS_OFFSET..COFF_NUM_SECTIONS_OFFSET + 2]
        .copy_from_slice(&1u16.to_le_bytes());
    buf[COFF_OPT_HEADER_SIZE_OFFSET..COFF_OPT_HEADER_SIZE_OFFSET + 2]
        .copy_from_slice(&(OPT_HEADER_SIZE as u16).to_le_bytes());

    buf[OPT_HEADER_OFFSET..OPT_HEADER_OFFSET + 2].copy_from_slice(&PE32_PLUS_MAGIC.to_le_bytes());
    buf[OPT_NUM_RVA_SIZES_OFFSET..OPT_NUM_RVA_SIZES_OFFSET + 4]
        .copy_from_slice(&16u32.to_le_bytes());
    buf[OPT_IMPORT_DIR_RVA_OFFSET..OPT_IMPORT_DIR_RVA_OFFSET + 4]
        .copy_from_slice(&IDATA_RVA.to_le_bytes());
    buf[OPT_IMPORT_DIR_SIZE_OFFSET..OPT_IMPORT_DIR_SIZE_OFFSET + 4]
        .copy_from_slice(&IMPORT_DIR_SIZE.to_le_bytes());

    buf[SECTION_TABLE_OFFSET..SECTION_TABLE_OFFSET + 6].copy_from_slice(b".idata");
    buf[SECTION_TABLE_OFFSET + 8..SECTION_TABLE_OFFSET + 12]
        .copy_from_slice(&IDATA_SIZE.to_le_bytes());
    buf[SECTION_TABLE_OFFSET + 12..SECTION_TABLE_OFFSET + 16]
        .copy_from_slice(&IDATA_RVA.to_le_bytes());
    buf[SECTION_TABLE_OFFSET + 16..SECTION_TABLE_OFFSET + 20]
        .copy_from_slice(&IDATA_SIZE.to_le_bytes());
    buf[SECTION_TABLE_OFFSET + 20..SECTION_TABLE_OFFSET + 24]
        .copy_from_slice(&(IDATA_FILE_OFFSET as u32).to_le_bytes());

    let mut str_cursor = IMPORT_STRINGS_OFFSET;
    for (idx, name) in import_names.iter().enumerate() {
        let desc = IDATA_FILE_OFFSET + idx * IMPORT_DESCRIPTOR_SIZE;
        let name_rva = IDATA_RVA + (str_cursor - IDATA_FILE_OFFSET) as u32;
        buf[desc + IMPORT_DESCRIPTOR_NAME_RVA_OFFSET..desc + IMPORT_DESCRIPTOR_NAME_RVA_OFFSET + 4]
            .copy_from_slice(&name_rva.to_le_bytes());
        let bytes = name.as_bytes();
        buf[str_cursor..str_cursor + bytes.len()].copy_from_slice(bytes);
        buf[str_cursor + bytes.len()] = 0;
        str_cursor += bytes.len() + 1;
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_pe64_import_names() {
        let pe = build_minimal_pe64_with_imports(&[
            "KERNEL32.dll",
            "avutil-61.dll",
            "API-MS-WIN-CRT-RUNTIME-L1-1-0.DLL",
        ]);
        let imports = parse_pe64_imports(&pe).expect("valid PE64");
        assert_eq!(
            imports,
            vec![
                "api-ms-win-crt-runtime-l1-1-0.dll",
                "avutil-61.dll",
                "kernel32.dll",
            ]
        );
    }

    #[test]
    fn rejects_mingw_runtime_and_missing_ffmpeg_imports_for_libmpv() {
        let audit = audit_imports(
            "libmpv-2.dll",
            vec![
                "kernel32.dll".to_owned(),
                "libwinpthread-1.dll".to_owned(),
                "avutil-61.dll".to_owned(),
            ],
        );
        assert!(!audit.passed());
        assert_eq!(audit.disallowed_imports, vec!["libwinpthread-1.dll"]);
        assert_eq!(audit.missing_required_ffmpeg_imports.len(), 5);
    }

    #[test]
    fn accepts_clean_unified_libmpv_imports() {
        let mut imports: Vec<String> = REQUIRED_FFMPEG_DLLS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        imports.push("kernel32.dll".to_owned());
        imports.push("d3d11.dll".to_owned());
        imports.push("api-ms-win-crt-heap-l1-1-0.dll".to_owned());
        let audit = audit_imports("libmpv-2.dll", imports);
        assert!(audit.passed());
    }

    #[test]
    fn rejects_non_pe_bytes() {
        assert_eq!(parse_pe64_imports(b"not a pe"), Err(PeError::TooSmall));
        let mut bad = vec![0u8; 128];
        bad[0..2].copy_from_slice(b"NO");
        assert_eq!(parse_pe64_imports(&bad), Err(PeError::BadDosSignature));
    }
}
