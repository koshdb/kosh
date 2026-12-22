//! Sample known processes on workspace events. No timers while idle or database probes.
use super::KoshWorkspace;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct MemorySample {
    desktop: Option<u64>,
    drivers: Option<u64>,
    count: usize,
}

impl KoshWorkspace {
    pub(super) fn sample_memory(&mut self) {
        self.memory = MemorySample::read(&self.manager.driver_pids(), resident_bytes);
    }
}

impl MemorySample {
    fn read(pids: &[u32], mut read: impl FnMut(u32) -> Option<u64>) -> Self {
        Self {
            desktop: read(std::process::id()),
            drivers: pids
                .iter()
                .try_fold(0u64, |size, pid| size.checked_add(read(*pid)?)),
            count: pids.len(),
        }
    }

    fn total(self) -> Option<u64> {
        self.desktop?.checked_add(self.drivers?)
    }

    pub(super) fn label(self) -> String {
        match self.total() {
            Some(bytes) => format!("RAM {:.1} MB", bytes as f64 / 1e6),
            None => "RAM —".into(),
        }
    }

    pub(super) fn detail(self) -> String {
        let size = |value: Option<u64>| {
            value.map_or_else(
                || "unavailable".to_string(),
                |bytes| format!("{:.1} MB", bytes as f64 / 1e6),
            )
        };
        format!(
            "Last resident sample · desktop {} · {} {} {}",
            size(self.desktop),
            self.count,
            if self.count == 1 { "driver" } else { "drivers" },
            size(self.drivers)
        )
    }
}

#[cfg(target_os = "macos")]
pub(super) fn resident_bytes(pid: u32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v0>::uninit();
    // SAFETY: the flavor specifies the exact output struct. Read only on success.
    unsafe {
        if libc::proc_pid_rusage(
            pid.try_into().ok()?,
            libc::RUSAGE_INFO_V0,
            info.as_mut_ptr().cast(),
        ) != 0
        {
            return None;
        }
        Some(info.assume_init().ri_resident_size)
    }
}

#[cfg(target_os = "linux")]
pub(super) fn resident_bytes(pid: u32) -> Option<u64> {
    // Read KiB directly. Arm kernels need not use 4 KiB pages.
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let kib = status
        .lines()
        .find_map(|s| s.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    kib.checked_mul(1024)
}

#[cfg(target_os = "windows")]
pub(super) fn resident_bytes(pid: u32) -> Option<u64> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: query only a known process and close every acquired handle.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let size = counters.cb;
        let ok = K32GetProcessMemoryInfo(handle, &mut counters, size);
        CloseHandle(handle);
        (ok != 0).then_some(counters.WorkingSetSize as u64)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub(super) fn resident_bytes(_: u32) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_decimal_mb_including_drivers() {
        let mut readings = [90_000_000, 7_000_000, 4_000_000].into_iter();
        let sample = MemorySample::read(&[17, 18], |_| readings.next());
        assert_eq!(sample.label(), "RAM 101.0 MB");
        assert!(sample.detail().contains("2 drivers 11.0 MB"));
        assert_eq!(
            MemorySample::read(&[], |_| Some(72_000_000)).label(),
            "RAM 72.0 MB"
        );
    }

    #[test]
    fn unreadable_driver_never_appears_as_zero() {
        let mut readings = [Some(10_000_000), None].into_iter();
        let sample = MemorySample::read(&[27], |_| readings.next().flatten());
        assert_eq!(sample.total(), None);
        assert!(sample.detail().contains("driver unavailable"));
    }

    #[test]
    fn reads_current_process_and_an_actual_child() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("workspace::memory::tests::wait_for_parent")
            .env("KOSH_MEMORY_TEST_CHILD", "yes")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // A just-spawned process can still have an empty working set.
        let mut ready = [0];
        std::io::Read::read_exact(child.stderr.as_mut().unwrap(), &mut ready).unwrap();
        assert_eq!(ready, [1]);
        let sample = MemorySample::read(&[child.id()], resident_bytes);
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        assert!(sample.desktop.unwrap() > 0);
        assert!(sample.drivers.unwrap() > 0);
    }

    #[test]
    fn wait_for_parent() {
        if std::env::var_os("KOSH_MEMORY_TEST_CHILD").is_some() {
            std::io::Write::write_all(&mut std::io::stderr(), &[1]).unwrap();
            std::io::stdin().read_line(&mut String::new()).unwrap();
        }
    }
}
