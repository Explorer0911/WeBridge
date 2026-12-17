use std::ptr::{null, null_mut};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::UI::Shell::{
    BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
    SHGetPathFromIDListW,
};

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

pub(crate) fn pick_windows_workspace_folder() -> Result<Option<String>, String> {
    let initialized = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    if initialized < 0 {
        return Err("无法初始化文件夹选择器".to_owned());
    }

    let title = wide("选择项目文件夹");
    let mut display_name = [0u16; 260];
    let browse = BROWSEINFOW {
        hwndOwner: null_mut(),
        pidlRoot: null_mut(),
        pszDisplayName: display_name.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };
    let pidl = unsafe { SHBrowseForFolderW(&browse) };
    let result = if pidl.is_null() {
        Ok(None)
    } else {
        let mut path = [0u16; 260];
        let ok = unsafe { SHGetPathFromIDListW(pidl, path.as_mut_ptr()) } != 0;
        unsafe { CoTaskMemFree(pidl.cast()) };
        if !ok {
            Err("无法读取所选文件夹".to_string())
        } else {
            let end = path
                .iter()
                .position(|value| *value == 0)
                .unwrap_or(path.len());
            let selected = String::from_utf16_lossy(&path[..end]);
            if selected.trim().is_empty() {
                Err("所选文件夹无效".to_string())
            } else {
                Ok(Some(selected))
            }
        }
    };
    unsafe { CoUninitialize() };
    result
}
