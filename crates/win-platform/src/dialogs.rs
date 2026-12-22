use std::path::{Path, PathBuf};

#[cfg(not(windows))]
use crate::PlatformError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscardChoice {
    Discard,
    Cancel,
}

/// The unsaved work a discard would drop, so its prompt names what is really at stake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsavedChangesKind {
    /// Trims or pins on the open video that no export has saved.
    SingleFileEdits,
    /// A merge queue whose clip order no merge has saved.
    MergeQueue,
}

#[must_use]
pub fn format_discard_edits_prompt(kind: UnsavedChangesKind, action_label: &str) -> String {
    match kind {
        UnsavedChangesKind::SingleFileEdits => {
            format!(
                "You have unexported trims, crops or pins.\n\nDiscard changes and {action_label}?"
            )
        }
        UnsavedChangesKind::MergeQueue => format!(
            "You have an unmerged clip order.\n\nDiscard the merge queue and {action_label}?"
        ),
    }
}

/// What the merge export is doing when Done leaves Merge. Leaving never changes its outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeExportState {
    /// No merge is exporting.
    Idle,
    /// A merge is writing or committing its file, and finishes it.
    Exporting,
    /// An aborted merge is winding down and saves no file.
    Canceling,
}

/// Done drops only the queue, so its prompt says what becomes of a merge still exporting.
#[must_use]
pub fn format_leave_merge_prompt(merge: MergeExportState) -> String {
    let outcome = match merge {
        MergeExportState::Idle => {
            return format_discard_edits_prompt(UnsavedChangesKind::MergeQueue, "leave Merge");
        }
        MergeExportState::Exporting => {
            "The running merge keeps exporting in the background and finishes its file."
        }
        MergeExportState::Canceling => "The merge is canceling and will not save a file.",
    };
    format!(
        "You have an unmerged clip order.\n\n{outcome} Discard the merge queue and leave Merge?"
    )
}

/// Names the export a close would cancel, and any unsaved work it would drop with it.
#[must_use]
pub fn format_cancel_export_prompt(
    destination_label: &str,
    discards: Option<UnsavedChangesKind>,
) -> String {
    let edits = match discards {
        None => "",
        Some(UnsavedChangesKind::SingleFileEdits) => {
            " Unexported trims, crops or pins are discarded too."
        }
        Some(UnsavedChangesKind::MergeQueue) => " The unmerged clip order is discarded too.",
    };
    format!(
        "Shear is still exporting {destination_label}.\n\nCancel the export and close Shear?{edits}"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverwriteChoice {
    Overwrite,
    Cancel,
}

/// Most file names an overwrite prompt lists before it counts the rest.
const OVERWRITE_PROMPT_MAX_NAMES: usize = 12;

/// Names every existing file an export would replace, so confirming covers exactly those files.
#[must_use]
pub fn format_overwrite_prompt(existing: &[PathBuf], is_source_file: bool) -> String {
    let name = |path: &PathBuf| {
        path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    };
    match existing {
        [path] if is_source_file => format!(
            "Overwrite \"{}\"?\n\nThis will permanently replace the original file on disk and cannot be undone.",
            name(path)
        ),
        [path] => format!(
            "Overwrite existing file \"{}\"?\n\nThis will permanently replace the file on disk and cannot be undone.",
            name(path)
        ),
        paths => {
            let mut names: Vec<String> = paths
                .iter()
                .take(OVERWRITE_PROMPT_MAX_NAMES)
                .map(name)
                .collect();
            if paths.len() > OVERWRITE_PROMPT_MAX_NAMES {
                names.push(format!(
                    "…and {} more",
                    paths.len() - OVERWRITE_PROMPT_MAX_NAMES
                ));
            }
            format!(
                "Overwrite {} existing files?\n\n{}\n\nThis will permanently replace each of these files on disk and cannot be undone.",
                paths.len(),
                names.join("\n")
            )
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveMediaFilterKind {
    Video,
    Audio,
    Gif,
}

#[must_use]
pub(crate) fn save_media_filter_kind(default_ext: &str) -> SaveMediaFilterKind {
    match default_ext
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "gif" => SaveMediaFilterKind::Gif,
        "m4a" | "opus" | "flac" | "mp3" | "wav" => SaveMediaFilterKind::Audio,
        _ => SaveMediaFilterKind::Video,
    }
}

pub(crate) fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let Some(s) = path.to_str() else {
        return path;
    };
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

/// Folder a save dialog should open in. The shell parser behind `IFileDialog::SetFolder` rejects
/// relative paths, forward slashes, and the `\\?\` prefix, so an existing `dir` is returned
/// absolute and non-verbatim. An empty `dir` (the parent of a bare file name) is the working
/// directory.
#[must_use]
pub(crate) fn dialog_start_folder(dir: &Path) -> Option<PathBuf> {
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let absolute = std::path::absolute(dir).ok()?;
    absolute.is_dir().then(|| strip_verbatim_prefix(absolute))
}

/// Filters `paths` to existing files, normalizes them (stripping any `\\?\` verbatim prefix),
/// and groups all siblings that share the parent directory of the first existing file.
#[must_use]
pub fn group_reveal_targets(paths: &[PathBuf]) -> Option<(PathBuf, Vec<PathBuf>)> {
    let mut parent_dir: Option<PathBuf> = None;
    let mut siblings = Vec::new();
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let norm =
            strip_verbatim_prefix(std::fs::canonicalize(path).unwrap_or_else(|_| path.clone()));
        let Some(parent) = norm.parent().filter(|p| !p.as_os_str().is_empty()) else {
            continue;
        };
        match &parent_dir {
            None => {
                parent_dir = Some(parent.to_path_buf());
                siblings.push(norm);
            }
            Some(dir) if dir == parent => {
                if !siblings.contains(&norm) {
                    siblings.push(norm);
                }
            }
            Some(_) => {}
        }
    }
    parent_dir.map(|dir| (dir, siblings))
}

#[cfg(windows)]
mod win_impl {
    use std::path::{Path, PathBuf};

    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize, IBindCtx,
    };
    use windows::Win32::UI::Shell::Common::{COMDLG_FILTERSPEC, ITEMIDLIST};
    use windows::Win32::UI::Shell::{
        FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT,
        FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, FileSaveDialog, IFileOpenDialog,
        IFileSaveDialog, ILCreateFromPathW, ILFindLastID, ILFree, IShellItem,
        SHCreateItemFromParsingName, SHOpenFolderAndSelectItems, SIGDN_FILESYSPATH,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_DEFBUTTON2, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_YESNO, MessageBoxW,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    use super::{
        DiscardChoice, OverwriteChoice, SaveMediaFilterKind, UnsavedChangesKind,
        dialog_start_folder, format_cancel_export_prompt, format_discard_edits_prompt,
        format_overwrite_prompt, save_media_filter_kind,
    };
    use crate::PlatformError;

    struct PidlGuard(*mut ITEMIDLIST);
    impl PidlGuard {
        fn from_path(path: &Path) -> Result<Self, PlatformError> {
            let wide = HSTRING::from(path);
            // SAFETY: `wide` is a valid NUL-terminated UTF-16 path; `ILCreateFromPathW` returns NULL on error.
            let pidl = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
            if pidl.is_null() {
                return Err(PlatformError::Win32(format!(
                    "ILCreateFromPathW failed for {}",
                    path.display()
                )));
            }
            Ok(Self(pidl))
        }

        fn as_ptr(&self) -> *const ITEMIDLIST {
            self.0.cast_const()
        }
    }
    impl Drop for PidlGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Frees PIDL allocated by `ILCreateFromPathW`.
                unsafe { ILFree(Some(self.0.cast_const())) };
                self.0 = std::ptr::null_mut();
            }
        }
    }

    struct ComGuard(bool);
    impl ComGuard {
        fn init() -> Self {
            // SAFETY: Initializes STA COM for shell file dialog calls on the calling thread.
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            Self(hr.is_ok())
        }
    }
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Matches successful CoInitializeEx on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    fn open_media_filters() -> [COMDLG_FILTERSPEC; 2] {
        [
            COMDLG_FILTERSPEC {
                pszName: w!("Media files"),
                pszSpec: w!(
                    "*.mp4;*.mkv;*.mov;*.ts;*.m2ts;*.webm;*.avi;*.m4v;*.mp3;*.flac;*.wav;*.m4a;*.opus"
                ),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All files"),
                pszSpec: w!("*.*"),
            },
        ]
    }

    fn shell_item_to_path(item: &IShellItem) -> Result<PathBuf, PlatformError> {
        // SAFETY: `item` is a live COM `IShellItem`; `CoTaskMemFree` releases the returned PWSTR.
        unsafe {
            let pwstr = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| PlatformError::Win32(format!("GetDisplayName: {e}")))?;
            let path = pwstr
                .to_string()
                .map_err(|e| PlatformError::Win32(e.to_string()));
            CoTaskMemFree(Some(pwstr.0.cast()));
            path.map(PathBuf::from)
        }
    }

    fn start_folder_item(dir: &Path) -> Option<IShellItem> {
        let folder = HSTRING::from(dialog_start_folder(dir)?.as_path());
        // SAFETY: `folder` is a valid NUL-terminated UTF-16 path that outlives the parsing call.
        unsafe { SHCreateItemFromParsingName(&folder, None::<&IBindCtx>) }.ok()
    }

    pub fn choose_folder_dialog(
        owner_hwnd: isize,
        initial_dir: Option<&Path>,
    ) -> Result<Option<PathBuf>, PlatformError> {
        let _com = ComGuard::init();
        // SAFETY: Creates standard Windows Shell FileOpenDialog COM object.
        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL) }
                .map_err(|e| PlatformError::Win32(format!("FileOpenDialog: {e}")))?;

        // SAFETY: Configures the dialog to pick a real folder and displays it modally.
        unsafe {
            if let Some(folder) = initial_dir.and_then(start_folder_item) {
                let _ = dialog.SetFolder(&folder);
            }
            let _ = dialog.SetTitle(w!("Choose export folder"));
            let opts = dialog.GetOptions().unwrap_or_default();
            dialog
                .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
                .map_err(|e| PlatformError::Win32(format!("SetOptions: {e}")))?;
            let owner = (owner_hwnd != 0).then_some(HWND(owner_hwnd as *mut _));
            if dialog.Show(owner).is_err() {
                return Ok(None);
            }
            let item = dialog
                .GetResult()
                .map_err(|e| PlatformError::Win32(format!("GetResult: {e}")))?;
            shell_item_to_path(&item).map(Some)
        }
    }

    pub fn open_media_dialog(owner_hwnd: isize) -> Result<Option<PathBuf>, PlatformError> {
        let _com = ComGuard::init();
        // SAFETY: Creates standard Windows Shell FileOpenDialog COM object.
        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL) }
                .map_err(|e| PlatformError::Win32(format!("FileOpenDialog: {e}")))?;

        let filters = open_media_filters();

        // SAFETY: Configures standard options and displays the modal Windows dialog.
        unsafe {
            let _ = dialog.SetTitle(w!("Open media file"));
            let _ = dialog.SetFileTypes(&filters);
            let opts = dialog.GetOptions().unwrap_or_default();
            let _ = dialog.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST);
            let owner = if owner_hwnd != 0 {
                Some(HWND(owner_hwnd as *mut _))
            } else {
                None
            };
            if dialog.Show(owner).is_err() {
                return Ok(None);
            }
            let item = dialog
                .GetResult()
                .map_err(|e| PlatformError::Win32(format!("GetResult: {e}")))?;
            shell_item_to_path(&item).map(Some)
        }
    }

    pub fn open_media_files_dialog(
        owner_hwnd: isize,
        title: &str,
    ) -> Result<Vec<PathBuf>, PlatformError> {
        let _com = ComGuard::init();
        // SAFETY: Creates standard Windows Shell FileOpenDialog COM object.
        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL) }
                .map_err(|e| PlatformError::Win32(format!("FileOpenDialog: {e}")))?;

        let filters = open_media_filters();
        let title_h = HSTRING::from(title);

        // SAFETY: Configures standard multi-select options and displays the modal Windows dialog.
        unsafe {
            let _ = dialog.SetTitle(PCWSTR(title_h.as_ptr()));
            let _ = dialog.SetFileTypes(&filters);
            let opts = dialog.GetOptions().unwrap_or_default();
            let _ = dialog
                .SetOptions(opts | FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST);
            let owner = if owner_hwnd != 0 {
                Some(HWND(owner_hwnd as *mut _))
            } else {
                None
            };
            if dialog.Show(owner).is_err() {
                return Ok(Vec::new());
            }
            let results = dialog
                .GetResults()
                .map_err(|e| PlatformError::Win32(format!("GetResults: {e}")))?;
            let count = results
                .GetCount()
                .map_err(|e| PlatformError::Win32(format!("GetCount: {e}")))?;
            let mut paths = Vec::with_capacity(count as usize);
            for i in 0..count {
                let item = results
                    .GetItemAt(i)
                    .map_err(|e| PlatformError::Win32(format!("GetItemAt: {e}")))?;
                paths.push(shell_item_to_path(&item)?);
            }
            Ok(paths)
        }
    }

    fn save_file_dialog(
        owner_hwnd: isize,
        title: PCWSTR,
        ok_label: Option<PCWSTR>,
        filters: &[COMDLG_FILTERSPEC],
        initial_dir: Option<&Path>,
        suggested_name: &str,
        default_ext: &str,
    ) -> Result<Option<PathBuf>, PlatformError> {
        let _com = ComGuard::init();
        // SAFETY: Creates standard Windows Shell FileSaveDialog COM object.
        let dialog: IFileSaveDialog =
            unsafe { CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL) }
                .map_err(|e| PlatformError::Win32(format!("FileSaveDialog: {e}")))?;

        let name_h = HSTRING::from(suggested_name);
        let ext_h = HSTRING::from(default_ext.trim_start_matches('.'));

        // SAFETY: Configures save dialog options and retrieves chosen file path.
        unsafe {
            // Without a folder the dialog opens wherever the last save went.
            if let Some(folder) = initial_dir.and_then(start_folder_item) {
                let _ = dialog.SetFolder(&folder);
            }
            let _ = dialog.SetTitle(title);
            if let Some(label) = ok_label {
                let _ = dialog.SetOkButtonLabel(label);
            }
            let _ = dialog.SetFileTypes(filters);
            let _ = dialog.SetFileName(PCWSTR(name_h.as_ptr()));
            let _ = dialog.SetDefaultExtension(PCWSTR(ext_h.as_ptr()));
            let opts = dialog.GetOptions().unwrap_or_default();
            let _ = dialog.SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST);
            let owner = if owner_hwnd != 0 {
                Some(HWND(owner_hwnd as *mut _))
            } else {
                None
            };
            if dialog.Show(owner).is_err() {
                return Ok(None);
            }
            let item = dialog
                .GetResult()
                .map_err(|e| PlatformError::Win32(format!("GetResult: {e}")))?;
            shell_item_to_path(&item).map(Some)
        }
    }

    fn save_media_dialog_titled(
        owner_hwnd: isize,
        title: &str,
        ok_label: PCWSTR,
        initial_dir: Option<&Path>,
        suggested_name: &str,
        default_ext: &str,
    ) -> Result<Option<PathBuf>, PlatformError> {
        let title_h = HSTRING::from(title);
        let gif_filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("Animated GIF (*.gif)"),
                pszSpec: w!("*.gif"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All files"),
                pszSpec: w!("*.*"),
            },
        ];
        let audio_filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("Audio container"),
                pszSpec: w!("*.m4a;*.opus;*.flac;*.mp3;*.wav;*.mkv"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("Video container"),
                pszSpec: w!("*.mp4;*.mkv;*.mov;*.webm"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All files"),
                pszSpec: w!("*.*"),
            },
        ];
        let video_filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("Video container"),
                pszSpec: w!("*.mp4;*.mkv;*.mov;*.webm"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("Audio container"),
                pszSpec: w!("*.m4a;*.opus;*.flac;*.mp3;*.wav;*.mkv"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("Animated GIF (*.gif)"),
                pszSpec: w!("*.gif"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All files"),
                pszSpec: w!("*.*"),
            },
        ];
        let filters: &[COMDLG_FILTERSPEC] = match save_media_filter_kind(default_ext) {
            SaveMediaFilterKind::Gif => &gif_filters,
            SaveMediaFilterKind::Audio => &audio_filters,
            SaveMediaFilterKind::Video => &video_filters,
        };
        save_file_dialog(
            owner_hwnd,
            PCWSTR(title_h.as_ptr()),
            Some(ok_label),
            filters,
            initial_dir,
            suggested_name,
            default_ext,
        )
    }

    pub fn save_media_dialog(
        owner_hwnd: isize,
        title: &str,
        initial_dir: Option<&Path>,
        suggested_name: &str,
        default_ext: &str,
    ) -> Result<Option<PathBuf>, PlatformError> {
        save_media_dialog_titled(
            owner_hwnd,
            title,
            w!("Export"),
            initial_dir,
            suggested_name,
            default_ext,
        )
    }

    pub fn choose_output_path_dialog(
        owner_hwnd: isize,
        initial_dir: Option<&Path>,
        suggested_name: &str,
        default_ext: &str,
    ) -> Result<Option<PathBuf>, PlatformError> {
        save_media_dialog_titled(
            owner_hwnd,
            "Choose output destination",
            w!("Select"),
            initial_dir,
            suggested_name,
            default_ext,
        )
    }

    pub fn save_png_dialog(
        owner_hwnd: isize,
        initial_dir: Option<&Path>,
        suggested_name: &str,
    ) -> Result<Option<PathBuf>, PlatformError> {
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("PNG image (*.png)"),
                pszSpec: w!("*.png"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All files"),
                pszSpec: w!("*.*"),
            },
        ];
        save_file_dialog(
            owner_hwnd,
            w!("Save frame snapshot"),
            None,
            &filters,
            initial_dir,
            suggested_name,
            "png",
        )
    }

    #[must_use]
    pub fn default_cut_output_path(source: &Path) -> PathBuf {
        let parent = source.parent().unwrap_or_else(|| Path::new("."));
        let stem = source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("clip");
        let ext = source.extension().and_then(|s| s.to_str()).unwrap_or("mp4");
        parent.join(format!("{stem}-cut.{ext}"))
    }

    pub fn reveal_in_explorer(paths: &[PathBuf]) -> Result<(), PlatformError> {
        let Some((parent_dir, sibling_files)) = super::group_reveal_targets(paths) else {
            return Err(PlatformError::Io(
                "no exported files found to reveal".to_owned(),
            ));
        };
        let _com = ComGuard::init();
        let folder_pidl = PidlGuard::from_path(&parent_dir)?;
        let mut item_guards = Vec::with_capacity(sibling_files.len());
        let mut child_pidls: Vec<*const ITEMIDLIST> = Vec::with_capacity(sibling_files.len());
        for file in &sibling_files {
            let guard = PidlGuard::from_path(file)?;
            // SAFETY: `guard.as_ptr()` is a non-null absolute PIDL kept alive in `item_guards`
            // until after `SHOpenFolderAndSelectItems` returns.
            let child = unsafe { ILFindLastID(guard.as_ptr()) }.cast_const();
            if !child.is_null() {
                child_pidls.push(child);
            }
            item_guards.push(guard);
        }
        let apidl = (!child_pidls.is_empty()).then_some(child_pidls.as_slice());
        // SAFETY: `folder_pidl` and every backing PIDL in `item_guards` remain valid for the
        // entire `SHOpenFolderAndSelectItems` call.
        unsafe { SHOpenFolderAndSelectItems(folder_pidl.as_ptr(), apidl, 0) }
            .map_err(|e| PlatformError::Win32(format!("SHOpenFolderAndSelectItems: {e}")))
    }

    #[must_use]
    pub fn confirm_discard_edits_dialog(
        owner_hwnd: isize,
        kind: UnsavedChangesKind,
        action_label: &str,
    ) -> DiscardChoice {
        confirm_discard(owner_hwnd, &format_discard_edits_prompt(kind, action_label))
    }

    /// Asks before Done drops the merge queue, with the prompt `format_leave_merge_prompt` wrote.
    #[must_use]
    pub fn confirm_leave_merge_dialog(owner_hwnd: isize, prompt: &str) -> DiscardChoice {
        confirm_discard(owner_hwnd, prompt)
    }

    #[must_use]
    pub fn confirm_cancel_export_dialog(
        owner_hwnd: isize,
        destination_label: &str,
        discards: Option<UnsavedChangesKind>,
    ) -> DiscardChoice {
        confirm_discard(
            owner_hwnd,
            &format_cancel_export_prompt(destination_label, discards),
        )
    }

    fn confirm_discard(owner_hwnd: isize, prompt: &str) -> DiscardChoice {
        let text = HSTRING::from(prompt);
        let owner = if owner_hwnd != 0 {
            Some(HWND(owner_hwnd as *mut _))
        } else {
            None
        };
        // SAFETY: `text` and caption are valid NUL-terminated UTF-16 strings; `owner` is either
        // `None` or a live parent HWND on which the modal warning dialog is centered.
        let choice = unsafe {
            MessageBoxW(
                owner,
                PCWSTR(text.as_ptr()),
                w!("Shear"),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            )
        };
        if choice == IDYES {
            DiscardChoice::Discard
        } else {
            DiscardChoice::Cancel
        }
    }

    #[must_use]
    pub fn confirm_overwrite_dialog(
        owner_hwnd: isize,
        existing: &[PathBuf],
        is_source_file: bool,
    ) -> OverwriteChoice {
        let prompt = format_overwrite_prompt(existing, is_source_file);
        let text = HSTRING::from(prompt);
        let owner = if owner_hwnd != 0 {
            Some(HWND(owner_hwnd as *mut _))
        } else {
            None
        };
        // SAFETY: `text` and caption are valid NUL-terminated UTF-16 strings; `owner` is either
        // `None` or a live parent HWND on which the modal warning dialog is centered.
        let choice = unsafe {
            MessageBoxW(
                owner,
                PCWSTR(text.as_ptr()),
                w!("Overwrite File"),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            )
        };
        if choice == IDYES {
            OverwriteChoice::Overwrite
        } else {
            OverwriteChoice::Cancel
        }
    }

    pub fn show_error_dialog(title: &str, message: &str) {
        let title_wide = HSTRING::from(title);
        let msg_wide = HSTRING::from(message);
        // SAFETY: `title_wide` and `msg_wide` are valid NUL-terminated UTF-16 strings.
        unsafe {
            MessageBoxW(
                None,
                PCWSTR(msg_wide.as_ptr()),
                PCWSTR(title_wide.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

#[cfg(windows)]
pub use win_impl::{
    choose_folder_dialog, choose_output_path_dialog, confirm_cancel_export_dialog,
    confirm_discard_edits_dialog, confirm_leave_merge_dialog, confirm_overwrite_dialog,
    default_cut_output_path, open_media_dialog, open_media_files_dialog, reveal_in_explorer,
    save_media_dialog, save_png_dialog, show_error_dialog,
};

#[cfg(not(windows))]
pub fn choose_folder_dialog(_: isize, _: Option<&Path>) -> Result<Option<PathBuf>, PlatformError> {
    Ok(None)
}
#[cfg(not(windows))]
pub fn open_media_dialog(_: isize) -> Result<Option<PathBuf>, PlatformError> {
    Ok(None)
}
#[cfg(not(windows))]
pub fn open_media_files_dialog(_: isize, _: &str) -> Result<Vec<PathBuf>, PlatformError> {
    Ok(Vec::new())
}
#[cfg(not(windows))]
pub fn save_media_dialog(
    _: isize,
    _: &str,
    _: Option<&Path>,
    _: &str,
    _: &str,
) -> Result<Option<PathBuf>, PlatformError> {
    Ok(None)
}
#[cfg(not(windows))]
pub fn choose_output_path_dialog(
    _: isize,
    _: Option<&Path>,
    _: &str,
    _: &str,
) -> Result<Option<PathBuf>, PlatformError> {
    Ok(None)
}
#[cfg(not(windows))]
pub fn save_png_dialog(
    _: isize,
    _: Option<&Path>,
    _: &str,
) -> Result<Option<PathBuf>, PlatformError> {
    Ok(None)
}
#[cfg(not(windows))]
pub fn default_cut_output_path(source: &Path) -> PathBuf {
    source.with_file_name("output-cut.mp4")
}
#[cfg(not(windows))]
pub fn reveal_in_explorer(_: &[PathBuf]) -> Result<(), PlatformError> {
    Ok(())
}
#[cfg(not(windows))]
#[must_use]
pub fn confirm_discard_edits_dialog(_: isize, _: UnsavedChangesKind, _: &str) -> DiscardChoice {
    DiscardChoice::Discard
}
#[cfg(not(windows))]
#[must_use]
pub fn confirm_leave_merge_dialog(_: isize, _: &str) -> DiscardChoice {
    DiscardChoice::Discard
}
#[cfg(not(windows))]
#[must_use]
pub fn confirm_cancel_export_dialog(
    _: isize,
    _: &str,
    _: Option<UnsavedChangesKind>,
) -> DiscardChoice {
    DiscardChoice::Discard
}
#[cfg(not(windows))]
#[must_use]
pub fn confirm_overwrite_dialog(_: isize, _: &[PathBuf], _: bool) -> OverwriteChoice {
    OverwriteChoice::Cancel
}
#[cfg(not(windows))]
pub fn show_error_dialog(title: &str, message: &str) {
    eprintln!("{title}: {message}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_reveal_targets_returns_none_for_empty_or_missing() {
        assert_eq!(group_reveal_targets(&[]), None);
        let missing = vec![
            std::env::temp_dir().join("shear_nonexistent_reveal_a.mp4"),
            std::env::temp_dir().join("shear_nonexistent_reveal_b.mp4"),
        ];
        assert_eq!(group_reveal_targets(&missing), None);
    }

    #[test]
    fn group_reveal_targets_groups_same_folder_siblings_and_strips_verbatim_prefix() {
        let root = std::env::temp_dir().join(format!("shear_reveal_test_{}", std::process::id()));
        let dir1 = root.join("dir1");
        let dir2 = root.join("dir2");
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();

        let file1 = dir1.join("clip-cut-01.mp4");
        let file2 = dir1.join("clip-cut-02.mp4");
        let file3 = dir2.join("other.mp4");
        std::fs::write(&file1, b"a").unwrap();
        std::fs::write(&file2, b"b").unwrap();
        std::fs::write(&file3, b"c").unwrap();

        let missing = root.join("missing.mp4");
        let res =
            group_reveal_targets(&[missing, file1.clone(), file3, file2.clone(), file1.clone()]);
        let (parent, siblings) = res.expect("should group existing siblings");

        let expected_dir1 = strip_verbatim_prefix(std::fs::canonicalize(&dir1).unwrap());
        let expected_file1 = strip_verbatim_prefix(std::fs::canonicalize(&file1).unwrap());
        let expected_file2 = strip_verbatim_prefix(std::fs::canonicalize(&file2).unwrap());

        assert_eq!(parent, expected_dir1);
        assert_eq!(siblings, vec![expected_file1, expected_file2]);
        assert!(!parent.to_string_lossy().starts_with(r"\\?\"));
        for s in &siblings {
            assert!(!s.to_string_lossy().starts_with(r"\\?\"));
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dialog_start_folder_is_absolute_and_resolves_bare_names_to_the_working_directory() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(dialog_start_folder(Path::new("")), Some(cwd.clone()));
        assert_eq!(dialog_start_folder(Path::new(".")), Some(cwd));
    }

    #[test]
    fn dialog_start_folder_rejects_missing_folders_and_files() {
        let root = std::env::temp_dir().join(format!("shear_dialog_folder_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("clip.mp4");
        std::fs::write(&file, b"a").unwrap();

        assert_eq!(dialog_start_folder(&root), Some(root.clone()));
        assert_eq!(dialog_start_folder(&file), None);
        assert_eq!(dialog_start_folder(&root.join("missing")), None);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn dialog_start_folder_strips_verbatim_prefix_and_forward_slashes() {
        let root =
            std::env::temp_dir().join(format!("shear_dialog_verbatim_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let plain = root.to_str().unwrap();

        let verbatim = PathBuf::from(format!(r"\\?\{plain}"));
        assert_eq!(dialog_start_folder(&verbatim), Some(root.clone()));
        let slashed = PathBuf::from(plain.replace('\\', "/"));
        assert_eq!(dialog_start_folder(&slashed), Some(root.clone()));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn format_discard_edits_prompt_names_the_work_each_mode_would_lose() {
        use UnsavedChangesKind::{MergeQueue, SingleFileEdits};
        for action in ["open a different video", "start a merge", "close Shear"] {
            assert_eq!(
                format_discard_edits_prompt(SingleFileEdits, action),
                format!(
                    "You have unexported trims, crops or pins.\n\nDiscard changes and {action}?"
                )
            );
        }
        for action in ["open a different video", "leave Merge", "close Shear"] {
            let merge = format_discard_edits_prompt(MergeQueue, action);
            assert_eq!(
                merge,
                format!(
                    "You have an unmerged clip order.\n\nDiscard the merge queue and {action}?"
                )
            );
            assert!(
                !merge.contains("trims") && !merge.contains("pins"),
                "{merge}"
            );
        }
    }

    #[test]
    fn format_leave_merge_prompt_promises_a_file_only_while_the_merge_still_saves_one() {
        assert_eq!(
            format_leave_merge_prompt(MergeExportState::Idle),
            format_discard_edits_prompt(UnsavedChangesKind::MergeQueue, "leave Merge")
        );
        assert_eq!(
            format_leave_merge_prompt(MergeExportState::Exporting),
            "You have an unmerged clip order.\n\nThe running merge keeps exporting in the background and finishes its file. Discard the merge queue and leave Merge?"
        );
        assert_eq!(
            format_leave_merge_prompt(MergeExportState::Canceling),
            "You have an unmerged clip order.\n\nThe merge is canceling and will not save a file. Discard the merge queue and leave Merge?"
        );
    }

    #[test]
    fn format_cancel_export_prompt_names_the_export_and_any_lost_work() {
        use UnsavedChangesKind::{MergeQueue, SingleFileEdits};
        let clean = format_cancel_export_prompt("clip-cut.mp4", None);
        assert_eq!(
            clean,
            "Shear is still exporting clip-cut.mp4.\n\nCancel the export and close Shear?"
        );

        let dirty = format_cancel_export_prompt("clip-cut.mp4", Some(SingleFileEdits));
        assert_eq!(
            dirty,
            format!("{clean} Unexported trims, crops or pins are discarded too.")
        );

        let merge = format_cancel_export_prompt("merged.mp4", Some(MergeQueue));
        assert!(merge.ends_with("The unmerged clip order is discarded too."));
        assert!(
            !merge.contains("trims") && !merge.contains("pins"),
            "{merge}"
        );
    }

    #[test]
    fn format_overwrite_prompt_distinguishes_source_and_other_existing_files() {
        let source = format_overwrite_prompt(&[PathBuf::from(r"C:\clips\clip.mp4")], true);
        assert!(source.starts_with("Overwrite \"clip.mp4\"?"));
        assert!(source.contains("permanently replace the original file on disk"));
        assert!(source.ends_with("cannot be undone."));

        let other = format_overwrite_prompt(&[PathBuf::from(r"C:\clips\clip-cut.mp4")], false);
        assert!(other.starts_with("Overwrite existing file \"clip-cut.mp4\"?"));
        assert!(other.contains("permanently replace the file on disk"));
        assert!(!other.contains("original file"));
        assert!(other.ends_with("cannot be undone."));
    }

    #[test]
    fn format_overwrite_prompt_lists_every_existing_split_output() {
        let split: Vec<PathBuf> = [1, 2, 4]
            .map(|i| PathBuf::from(format!(r"C:\clips\clip-cut-0{i}.mp4")))
            .into();
        assert_eq!(
            format_overwrite_prompt(&split, false),
            "Overwrite 3 existing files?\n\nclip-cut-01.mp4\nclip-cut-02.mp4\nclip-cut-04.mp4\n\n\
             This will permanently replace each of these files on disk and cannot be undone."
        );

        let many: Vec<PathBuf> = (1..=20)
            .map(|i| PathBuf::from(format!(r"C:\clips\clip-cut-{i:02}.mp4")))
            .collect();
        let prompt = format_overwrite_prompt(&many, false);
        assert!(prompt.starts_with("Overwrite 20 existing files?\n\nclip-cut-01.mp4\n"));
        assert!(prompt.contains("\nclip-cut-12.mp4\n…and 8 more\n\n"));
        assert!(!prompt.contains("clip-cut-13.mp4"));
    }

    #[test]
    fn save_media_filter_kind_classifies_gif_audio_and_video_extensions() {
        assert_eq!(save_media_filter_kind("gif"), SaveMediaFilterKind::Gif);
        assert_eq!(save_media_filter_kind(".GIF"), SaveMediaFilterKind::Gif);
        for ext in ["m4a", ".OPUS", "flac", "mp3", ".wav"] {
            assert_eq!(save_media_filter_kind(ext), SaveMediaFilterKind::Audio);
        }
        for ext in ["mp4", ".MKV", "mov", "webm", ""] {
            assert_eq!(save_media_filter_kind(ext), SaveMediaFilterKind::Video);
        }
    }
}
