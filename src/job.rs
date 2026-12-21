// Only children started by this viewer are in the job. Windows closes the
// non-inherited handle even if the viewer is terminated without running Drop.
use super::diagnostics::log;
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::Child,
    ptr::null,
    sync::OnceLock,
};
use windows_sys::Win32::System::JobObjects::*;

pub fn create() -> io::Result<OwnedHandle> {
    unsafe {
        let raw = CreateJobObjectW(null(), null());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}

pub fn attach(child: &Child) {
    static JOB: OnceLock<io::Result<OwnedHandle>> = OnceLock::new();
    match JOB.get_or_init(create) {
        Err(e) => log(format!("Cannot create cleanup job: {e}")),
        Ok(job) => unsafe {
            if AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) == 0 {
                log(format!(
                    "Cannot attach child {} to cleanup job: {}",
                    child.id(),
                    io::Error::last_os_error()
                ));
            }
        },
    }
}
