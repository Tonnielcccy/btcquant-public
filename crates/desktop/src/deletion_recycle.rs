//! 在独立 STA 线程中调用系统回收站，不降级为永久删除。
use std::path::PathBuf;

pub(super) fn recycle(paths: &[PathBuf]) -> Result<(), String> {
    let paths = paths.to_vec();
    std::thread::spawn(move || recycle_windows(&paths))
        .join()
        .map_err(|_| "系统回收任务中断".to_owned())?
}

#[cfg(windows)]
fn recycle_windows(paths: &[PathBuf]) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IBindCtx, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IFileOperationProgressSink, IShellItem,
        SHCreateItemFromParsingName, FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE,
        FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }
    let operation = || -> windows::core::Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _apartment = Apartment;
            let operation: IFileOperation =
                CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            operation.SetOperationFlags(
                FOFX_RECYCLEONDELETE
                    | FOFX_ADDUNDORECORD
                    | FOFX_EARLYFAILURE
                    | FOF_NOERRORUI
                    | FOF_NOCONFIRMATION
                    | FOF_SILENT,
            )?;
            for path in paths {
                let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
                let item: IShellItem =
                    SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None::<&IBindCtx>)?;
                operation.DeleteItem(&item, None::<&IFileOperationProgressSink>)?;
            }
            operation.PerformOperations()?;
            if operation.GetAnyOperationsAborted()?.as_bool() {
                return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                    0x800704C7u32 as i32,
                )));
            }
            Ok(())
        }
    };
    operation().map_err(|e| format!("系统回收站返回 {e}"))
}

#[cfg(not(windows))]
fn recycle_windows(_: &[PathBuf]) -> Result<(), String> {
    Err("当前平台暂不支持系统回收站".into())
}
