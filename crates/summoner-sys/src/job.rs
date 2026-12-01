//! Windows: whether this process runs inside a job that ends it when the job's last handle closes
//! (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`). The host program's orphan rule on Windows: the supervisor spawns it into
//! such a job and holds the job's only handle, so the supervisor's death ends the job and the host with it. A host
//! outside such a job (started by hand) could outlive its parent: it refuses to run.
//!
//! A deliberately Windows-only API: job objects have no unix counterpart (there the host watches its parent's exit
//! instead), so this module exists only on Windows and is not part of the macOS or Linux public surface.
use std::io;
use windows_sys::Win32::System::JobObjects::{
    IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, QueryInformationJobObject,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Whether this process's job (the immediate one, when jobs are nested) ends it when the job closes. `false` outside
/// any job.
pub fn in_kill_on_close_job() -> io::Result<bool> {
    let mut in_job = 0;
    // SAFETY: our own process's pseudo handle; a null job asks about any job; a live out-parameter.
    if unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if in_job == 0 {
        return Ok(false);
    }
    // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is a valid out-parameter.
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a null job is this process's own (the immediate one when nested); a live structure of the class's size,
    // the size passed; the call writes at most that many bytes and keeps no pointer.
    let ok = unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // The mutation check (never in a normal build): any job passes. `only_a_kill_on_close_job_counts` must fail.
    if cfg!(mutant_job_any_job_ok) {
        return Ok(true);
    }
    Ok(info.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE != 0)
}

/// The lab's view of the refusal (feature `lab-deaths`, the test builds only): `cmd` run in a new job of its own
/// WITHOUT the kill-on-close limit, nested in this process's job, and assigned before its first instruction (it is
/// created suspended, assigned, then resumed), so a test can see a host program refuse a job that would let it outlive
/// its parent. It loosens nothing: the child is in this process's job as well, and in one more. Returns the child and
/// the new job (the job is closed with the handle).
#[cfg(feature = "lab-deaths")]
pub fn spawn_in_a_job_without_kill_on_close(
    cmd: &mut std::process::Command,
) -> io::Result<(std::process::Child, std::os::windows::io::OwnedHandle)> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
    use windows_sys::Win32::System::Threading::{
        CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
    };
    // SAFETY: an anonymous job with the default security (no limit set: kill-on-close is off).
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just created, owned by nothing else.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let mut child = cmd.creation_flags(CREATE_SUSPENDED).spawn()?;
    let pid = child.id();
    let fail = |child: &mut std::process::Child| {
        let e = io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        Err(e)
    };
    // SAFETY: our job; the child's process handle, live while `child` is.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
        return fail(&mut child);
    }
    // The child's one thread, found by its owner, resumed.
    // SAFETY: a snapshot of every thread; closed below.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return fail(&mut child);
    }
    // SAFETY: an all-zero THREADENTRY32 with its size set is the walk's valid in/out parameter.
    let mut t: THREADENTRY32 = unsafe { std::mem::zeroed() };
    t.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut resumed = false;
    // SAFETY: the live snapshot and a live entry of its stated size.
    let mut more = unsafe { Thread32First(snap, &mut t) } != 0;
    while more {
        if t.th32OwnerProcessID == pid {
            // SAFETY: a thread id from the snapshot; the handle is closed at once.
            let th = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, t.th32ThreadID) };
            if !th.is_null() {
                // SAFETY: a live thread handle with the resume right, closed once.
                unsafe {
                    resumed = ResumeThread(th) != u32::MAX;
                    CloseHandle(th);
                }
            }
            break;
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snap, &mut t) } != 0;
    }
    // SAFETY: the snapshot, closed once.
    unsafe { CloseHandle(snap) };
    if !resumed {
        return fail(&mut child);
    }
    Ok((child, job))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject,
    };

    /// The child's answer, as its exit code: 10 yes, 11 no, 12 the check failed.
    fn child_answer() -> i32 {
        match in_kill_on_close_job() {
            Ok(true) => 10,
            Ok(false) => 11,
            Err(_) => 12,
        }
    }

    /// Runs this test binary as a child in a new job (with `KILL_ON_JOB_CLOSE` when `kill_on_close`), and returns its
    /// answer. The child waits on its stdin until it has been assigned, so the job it was created in (an inherited
    /// one) never decides the answer.
    fn answer_in_job(kill_on_close: bool) -> i32 {
        // SAFETY: an anonymous job with the default security.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        assert!(!job.is_null(), "{}", io::Error::last_os_error());
        // SAFETY: just created, owned by nothing else.
        let job = unsafe {
            <std::os::windows::io::OwnedHandle as std::os::windows::io::FromRawHandle>::from_raw_handle(job)
        };
        // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is valid; only the limit flags are set.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        if kill_on_close {
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        // SAFETY: our job and a live structure of the class's size.
        let set = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        assert_ne!(set, 0, "{}", io::Error::last_os_error());
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "job::tests::only_a_kill_on_close_job_counts",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("SUMMONER_JOB_CHILD", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // SAFETY: our job; the child's process handle, live while `child` is.
        let assigned =
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) };
        assert_ne!(assigned, 0, "{}", io::Error::last_os_error());
        child.stdin.take().unwrap().write_all(b"go").unwrap();
        let code = child.wait().unwrap().code().unwrap_or(-1);
        drop(job);
        code
    }

    /// A process in a kill-on-close job counts; one in a job without the limit does not (nor one in no job, which the
    /// first branch of the check answers). `--cfg mutant_job_any_job_ok` must fail this.
    #[test]
    fn only_a_kill_on_close_job_counts() {
        if std::env::var_os("SUMMONER_JOB_CHILD").is_some() {
            let mut go = [0u8; 2];
            let _ = std::io::stdin().read_exact(&mut go);
            std::process::exit(child_answer());
        }
        assert_eq!(answer_in_job(true), 10, "a kill-on-close job");
        assert_eq!(answer_in_job(false), 11, "a job without the limit");
    }
}
