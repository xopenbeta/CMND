//! Native Windows process snapshots for the CPU cell list.
//!
//! The layout below follows the x64 `SYSTEM_PROCESS_INFORMATION` records
//! returned by `NtQuerySystemInformation`. This is a deliberately small,
//! independent implementation: only the fields CMND needs for CPU usage are
//! read.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::time::Instant;

const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023_u32 as i32;
const INITIAL_BUFFER_BYTES: usize = 512 * 1024;
const MAX_BUFFER_BYTES: usize = 64 * 1024 * 1024;
const FILETIME_TICKS_PER_SECOND: f64 = 10_000_000.0;

#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

const _: () = assert!(size_of::<SystemProcessInformation>() == 256);
const _: () = assert!(size_of::<UnicodeString>() == 16);

#[link(name = "ntdll")]
unsafe extern "system" {
    #[link_name = "NtQuerySystemInformation"]
    fn query_system_information(
        system_information_class: u32,
        system_information: *mut c_void,
        system_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ProcessKey {
    pid: u32,
    create_time: i64,
}

pub(super) struct ProcessSample {
    pub(super) pid: u32,
    pub(super) name: String,
    pub(super) cpu_percent: f64,
}

pub(super) struct WinProcesses {
    buffer: Vec<u64>,
    previous: HashMap<ProcessKey, i64>,
    last_sample: Option<Instant>,
}

impl WinProcesses {
    pub(super) fn new() -> Self {
        let words = (INITIAL_BUFFER_BYTES / size_of::<u64>()).max(1);
        Self {
            buffer: vec![0; words],
            previous: HashMap::new(),
            last_sample: None,
        }
    }

    /// Establish the CPU counter baseline without exposing the first zero
    /// sample to the UI.
    pub(super) fn prime(&mut self, logical_cpus: usize) {
        let _ = self.sample(logical_cpus);
    }

    /// Read the current process list and return per-process CPU shares. The
    /// result still includes zero-CPU processes so the caller can use the
    /// values for process details as well.
    pub(super) fn sample(&mut self, logical_cpus: usize) -> Option<Vec<ProcessSample>> {
        let started = Instant::now();
        let elapsed = self
            .last_sample
            .map(|last| started.duration_since(last).as_secs_f64())
            .unwrap_or(0.0);
        if !self.query() {
            return None;
        }

        let length = self.buffer.len().checked_mul(size_of::<u64>())?;
        let base = self.buffer.as_ptr().cast::<u8>();
        let logical_cpus = logical_cpus.max(1);
        let mut offset = 0usize;
        let mut current = HashMap::with_capacity(512);
        let mut rows = Vec::with_capacity(512);

        loop {
            let header_end = offset.checked_add(size_of::<SystemProcessInformation>())?;
            if header_end > length {
                break;
            }
            // The OS returns this structure at a naturally aligned offset.
            // Reading unaligned keeps the parser valid even if a future
            // provider returns a tighter buffer.
            let info =
                unsafe { ptr::read_unaligned(base.add(offset).cast::<SystemProcessInformation>()) };
            let pid = info.unique_process_id as u32;
            if pid != 0 {
                let key = ProcessKey {
                    pid,
                    create_time: info.create_time,
                };
                let ticks = info.user_time.saturating_add(info.kernel_time).max(0);
                let cpu_percent = self
                    .previous
                    .get(&key)
                    .map(|previous| {
                        cpu_share(ticks.saturating_sub(*previous), elapsed, logical_cpus)
                    })
                    .unwrap_or(0.0);
                let name = unsafe { image_name(info.image_name, base, length) }
                    .unwrap_or_else(|| format!("process {pid}"));
                current.insert(key, ticks);
                rows.push(ProcessSample {
                    pid,
                    name,
                    cpu_percent,
                });
            }

            let next = info.next_entry_offset as usize;
            if next == 0 {
                break;
            }
            let next_offset = offset.checked_add(next)?;
            if next_offset <= offset
                || next_offset
                    .checked_add(size_of::<SystemProcessInformation>())
                    .is_none_or(|end| end > length)
            {
                break;
            }
            offset = next_offset;
        }

        self.previous = current;
        self.last_sample = Some(started);
        Some(rows)
    }

    fn query(&mut self) -> bool {
        let mut needed = 0u32;
        loop {
            let current = self.buffer.len().saturating_mul(size_of::<u64>());
            if current == 0 || current > u32::MAX as usize {
                return false;
            }
            let status = unsafe {
                query_system_information(
                    SYSTEM_PROCESS_INFORMATION_CLASS,
                    self.buffer.as_mut_ptr().cast::<c_void>(),
                    current as u32,
                    &mut needed,
                )
            };
            if status >= 0 {
                if needed as usize > current {
                    if !self.grow(needed as usize, current) {
                        return false;
                    }
                    continue;
                }
                return true;
            }
            if status != STATUS_INFO_LENGTH_MISMATCH && status != STATUS_BUFFER_TOO_SMALL {
                return false;
            }
            if !self.grow(needed as usize, current) {
                return false;
            }
        }
    }

    fn grow(&mut self, requested: usize, current: usize) -> bool {
        let next = requested
            .max(current.saturating_mul(2))
            .max(current.saturating_add(1024));
        let next = (next + 7) & !7;
        if next > MAX_BUFFER_BYTES || next <= current {
            return false;
        }
        self.buffer.resize(next / size_of::<u64>(), 0);
        true
    }
}

fn cpu_share(delta_ticks: i64, elapsed_seconds: f64, logical_cpus: usize) -> f64 {
    if delta_ticks <= 0 {
        return 0.0;
    }
    let capacity = elapsed_seconds * FILETIME_TICKS_PER_SECOND * logical_cpus.max(1) as f64;
    if !capacity.is_finite() || capacity <= 0.0 {
        return 0.0;
    }
    ((delta_ticks as f64 / capacity) * 100.0).clamp(0.0, 100.0)
}

unsafe fn image_name(
    value: UnicodeString,
    base: *const u8,
    buffer_length: usize,
) -> Option<String> {
    let bytes = value.length as usize;
    if bytes == 0 || bytes % 2 != 0 || value.buffer.is_null() {
        return None;
    }
    let start = value.buffer as usize;
    let end = start.checked_add(bytes)?;
    let base_start = base as usize;
    let base_end = base_start.checked_add(buffer_length)?;
    if start < base_start || end > base_end {
        return None;
    }
    let units = unsafe { std::slice::from_raw_parts(value.buffer, bytes / 2) };
    let text = String::from_utf16_lossy(units);
    let text = text.trim_end_matches('\0').trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_layout_matches_the_x64_process_record() {
        assert_eq!(size_of::<SystemProcessInformation>(), 256);
        assert_eq!(size_of::<UnicodeString>(), 16);
    }

    #[test]
    fn cpu_share_is_normalized_to_the_whole_machine() {
        // One full core for one second on a four-core machine is 25%.
        assert!((cpu_share(10_000_000, 1.0, 4) - 25.0).abs() < 1e-6);
        assert_eq!(cpu_share(10_000_000, 0.0, 4), 0.0);
        assert_eq!(cpu_share(-1, 1.0, 4), 0.0);
        assert_eq!(cpu_share(10_000_000_000, 1.0, 1), 100.0);
    }

    #[test]
    fn native_snapshot_returns_processes() {
        let mut source = WinProcesses::new();
        let rows = source.sample(1).expect("native process query");
        assert!(!rows.is_empty());
        assert!(rows.iter().any(|row| !row.name.is_empty()));
    }
}
