/// Applies nice and idle I/O priority to the current process (Linux).
pub fn apply_priority(nice: i32, ioprio_idle: bool) {
    #[cfg(target_os = "linux")]
    unsafe {
        // PRIO_PROCESS = 0, who = 0 => current process.
        let _ = libc::setpriority(libc::PRIO_PROCESS, 0, nice);
        if ioprio_idle {
            const IOPRIO_WHO_PROCESS: libc::c_long = 1;
            const IOPRIO_CLASS_IDLE: libc::c_long = 3;
            let ioprio = IOPRIO_CLASS_IDLE << 13;
            let _ = libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, ioprio);
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (nice, ioprio_idle);
    }
}
