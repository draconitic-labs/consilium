//! Which process is ours. A pid can be reused, so it is always paired with
//! the moment its process started.

/// When `pid` started, in the system's own unit; `None` once it has ended.
#[cfg(target_os = "linux")]
pub(super) fn started(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 22; the fields after the command name start at field 3.
    let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
    if fields.next()? == "Z" {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

#[cfg(target_os = "macos")]
pub(super) fn started(pid: u32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: the buffer is as large as the size passed with it, and an
    // all-zero proc_bsdinfo is valid.
    let (read, info) = unsafe {
        let read = libc::proc_pidinfo(
            i32::try_from(pid).ok()?,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        );
        (read, info.assume_init())
    };
    (read == size && info.pbi_status != libc::SZOMB)
        .then_some(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}

#[cfg(windows)]
mod handle {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::OpenProcess;

    pub struct Process(pub HANDLE);
    impl Process {
        pub fn open(pid: u32, access: u32) -> Option<Self> {
            // SAFETY: no pointers are passed; a null handle is rejected.
            let handle = unsafe { OpenProcess(access, 0, pid) };
            (!handle.is_null()).then_some(Self(handle))
        }
    }
    impl Drop for Process {
        fn drop(&mut self) {
            // SAFETY: this handle came from OpenProcess and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(windows)]
pub(super) fn started(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{FILETIME, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE,
    };
    let process =
        handle::Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE)?;
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let [mut created, mut exited, mut kernel, mut user] = [zero; 4];
    // SAFETY: the handle is open and all four out-pointers are live.
    let ok = unsafe {
        WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT
            && GetProcessTimes(process.0, &mut created, &mut exited, &mut kernel, &mut user) != 0
    };
    ok.then_some(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

#[cfg(windows)]
pub(super) fn end(pid: u32) {
    use windows_sys::Win32::System::Threading::{TerminateProcess, PROCESS_TERMINATE};
    if let Some(process) = handle::Process::open(pid, PROCESS_TERMINATE) {
        // SAFETY: the handle is open and allows termination.
        unsafe { TerminateProcess(process.0, 1) };
    }
}
