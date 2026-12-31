use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::time::Instant;

use sysinfo::{
    Disks, Networks, Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind, Users,
};

use crate::metric::{CellItem, MetricKind};

#[cfg(all(target_os = "windows", target_pointer_width = "64"))]
mod win_process;

/// Maximum number of items kept per metric in a snapshot; the layout drops
/// whatever does not fit on screen anyway.
const MAX_ITEMS_PER_METRIC: usize = 64;
/// Include a process once it uses this much of a single core. A fixed share
/// of the whole machine hid most low-usage processes on many-core systems.
const CPU_ITEM_MIN_CORE_PERCENT: f64 = 0.1;

/// Detailed information about one process, collected with the process
/// refresh. The detailed cell view reads this instead of re-querying the OS.
#[derive(Clone, Debug, Default)]
pub struct ProcessDetails {
    pub id: String,
    pub pid: u32,
    pub name: String,
    pub executable: Option<String>,
    pub command: String,
    pub working_directory: Option<String>,
    pub parent_pid: Option<u32>,
    pub parent_name: Option<String>,
    pub user: Option<String>,
    pub status: String,
    /// Seconds since the Unix epoch.
    pub start_time: u64,
    pub run_time: u64,
    /// CPU usage normalized to the whole machine (0-100).
    pub cpu_percent: f32,
    pub cpu_time_ms: u64,
    pub memory_bytes: u64,
    pub virtual_memory_bytes: u64,
    pub disk_read_rate: f64,
    pub disk_write_rate: f64,
    pub disk_total_read_bytes: u64,
    pub disk_total_written_bytes: u64,
    pub tasks: Option<usize>,
}

/// System-level totals plus the per-metric cell items for one sample tick.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// System-wide CPU usage, 0-100.
    pub cpu_percent: f64,
    pub memory_used_bytes: f64,
    pub memory_total_bytes: f64,
    /// Total network receive/transmit rate in bytes per second.
    pub net_rx_rate: f64,
    pub net_tx_rate: f64,
    /// Total disk read/write rate in bytes per second, aggregated from
    /// per-process I/O counters.
    pub disk_read_rate: f64,
    pub disk_write_rate: f64,
    /// Fraction of total disk space used, 0-100.
    pub disk_used_percent: f64,
    /// Cell items, one list per [`MetricKind`] (see [`MetricKind::index`]).
    pub items: Vec<Vec<CellItem>>,
    /// Process details keyed by the same id used by the cell items.
    pub processes: HashMap<String, ProcessDetails>,
}

impl Snapshot {
    pub fn empty() -> Self {
        Snapshot {
            items: vec![Vec::new(); 4],
            ..Default::default()
        }
    }

    /// Cell items for one metric.
    pub fn items_for(&self, kind: MetricKind) -> &[CellItem] {
        &self.items[kind.index()]
    }

    /// Detailed process information for a cell id such as `pid:123`.
    pub fn process(&self, id: &str) -> Option<&ProcessDetails> {
        self.processes.get(id)
    }

    /// Fraction (0..=1) of the resource currently in use, for the optional
    /// usage-scaled cell area. CPU, memory and disk have a total to divide
    /// by; network has no capacity percentage, so it uses the full area.
    pub fn usage_fraction(&self, kind: MetricKind) -> f32 {
        let fraction = match kind {
            MetricKind::Cpu => self.cpu_percent / 100.0,
            MetricKind::Memory => {
                if self.memory_total_bytes > 0.0 {
                    self.memory_used_bytes / self.memory_total_bytes
                } else {
                    0.0
                }
            }
            MetricKind::Network => 1.0,
            MetricKind::Disk => self.disk_used_percent / 100.0,
        };
        fraction.clamp(0.0, 1.0) as f32
    }
}

/// Collects one [`Snapshot`] per refresh. Holds all sysinfo state; the UI
/// never touches sysinfo directly.
pub struct Sampler {
    system: System,
    networks: Networks,
    disks: Disks,
    users: Users,
    last_refresh: Instant,
    last_process_refresh: Instant,
    primed: bool,
    #[cfg(all(target_os = "windows", target_pointer_width = "64"))]
    win_processes: win_process::WinProcesses,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        // Default RefreshKind enables memory and CPU, which is all we need at
        // startup; the first regular refresh fills in the rest. CPU usage
        // only becomes meaningful from the second sample on.
        let mut system = System::new();
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, process_refresh_kind());
        let networks = Networks::new_with_refreshed_list();
        let disks = Disks::new_with_refreshed_list();
        let users = Users::new_with_refreshed_list();
        #[cfg(all(target_os = "windows", target_pointer_width = "64"))]
        let win_processes = {
            let mut win_processes = win_process::WinProcesses::new();
            win_processes.prime(system.cpus().len().max(1));
            win_processes
        };
        Sampler {
            system,
            networks,
            disks,
            users,
            last_refresh: Instant::now(),
            last_process_refresh: Instant::now(),
            primed: false,
            #[cfg(all(target_os = "windows", target_pointer_width = "64"))]
            win_processes,
        }
    }

    /// Refreshes all metrics and returns a snapshot. `interval` is only a
    /// hint; rates are computed from the actually elapsed time.
    pub fn refresh(&mut self, interval: std::time::Duration) -> Snapshot {
        self.refresh_with(interval, true, None)
    }

    /// Refreshes system totals every tick, but can defer the expensive
    /// all-process scan until the cell view needs new items. While the cell
    /// list is paused, just the focused process is refreshed for its details.
    pub fn refresh_with(
        &mut self,
        _interval: std::time::Duration,
        refresh_processes: bool,
        focus_pid: Option<u32>,
    ) -> Snapshot {
        let elapsed = self.last_refresh.elapsed().as_secs_f64().max(0.001);
        self.last_refresh = Instant::now();
        let process_elapsed = if refresh_processes {
            let process_elapsed = self.last_process_refresh.elapsed().as_secs_f64().max(0.001);
            self.last_process_refresh = Instant::now();
            process_elapsed
        } else {
            elapsed
        };

        if refresh_processes {
            self.system.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                process_refresh_kind(),
            );
        } else if let Some(pid) = focus_pid {
            let target = Pid::from_u32(pid);
            self.system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[target]),
                true,
                process_refresh_kind(),
            );
        }
        self.system.refresh_memory();
        self.system.refresh_cpu_usage();
        self.networks.refresh(true);
        self.disks.refresh(true);

        let snapshot = self.build_snapshot(elapsed, process_elapsed, refresh_processes, focus_pid);
        self.primed = true;
        snapshot
    }

    /// True once at least one refresh has completed (CPU usage is only
    /// meaningful from the second sample on).
    pub fn is_primed(&self) -> bool {
        self.primed
    }

    fn build_snapshot(
        &mut self,
        elapsed: f64,
        process_elapsed: f64,
        refresh_processes: bool,
        focus_pid: Option<u32>,
    ) -> Snapshot {
        let mut snapshot = Snapshot::empty();

        snapshot.cpu_percent = self.system.global_cpu_usage().max(0.0) as f64;
        snapshot.memory_used_bytes = self.system.used_memory() as f64;
        snapshot.memory_total_bytes = self.system.total_memory() as f64;

        // cpu_usage() 是单核口径（100% = 一个核），除以核数归一为
        // "占总 CPU 的百分比"，所有进程之和不超过 100%。
        let cores = self.system.cpus().len().max(1) as f64;

        #[cfg(all(target_os = "windows", target_pointer_width = "64"))]
        let native_processes = if refresh_processes {
            self.win_processes.sample(self.system.cpus().len().max(1))
        } else {
            None
        };

        if refresh_processes {
            let mut cpu_items = Vec::new();
            let mut memory_items = Vec::new();
            let mut disk_items = Vec::new();
            for (pid, process) in self.system.processes() {
                let name = process_name(*pid, process);
                let id = pid_key(*pid);
                let cpu_core = process.cpu_usage().max(0.0) as f64;
                let cpu = cpu_core / cores;
                let memory = process.memory() as f64;
                let usage = process.disk_usage();
                let read = usage.read_bytes as f64 / process_elapsed;
                let written = usage.written_bytes as f64 / process_elapsed;

                if cpu_core > CPU_ITEM_MIN_CORE_PERCENT {
                    cpu_items.push(CellItem {
                        id: id.clone(),
                        label: name.clone(),
                        value: cpu,
                    });
                }
                if memory > 0.0 {
                    memory_items.push(CellItem {
                        id: id.clone(),
                        label: name.clone(),
                        value: memory,
                    });
                }
                if read + written > 0.05 {
                    disk_items.push(CellItem {
                        id,
                        label: name,
                        value: read + written,
                    });
                }
            }
            snapshot.items[MetricKind::Cpu.index()] = top_n(cpu_items);
            snapshot.items[MetricKind::Memory.index()] = top_n(memory_items);
            snapshot.items[MetricKind::Disk.index()] = top_n(disk_items);

            // The Windows native snapshot provides the complete process list
            // and CPU shares. Keep the sysinfo list as a fallback if the
            // native query fails or has no readings yet.
            #[cfg(all(target_os = "windows", target_pointer_width = "64"))]
            if let Some(rows) = &native_processes {
                let items: Vec<CellItem> = rows
                    .iter()
                    .filter(|row| row.cpu_percent > 0.0)
                    .map(|row| CellItem {
                        id: format!("pid:{}", row.pid),
                        label: row.name.clone(),
                        value: row.cpu_percent,
                    })
                    .collect();
                if !items.is_empty() {
                    snapshot.items[MetricKind::Cpu.index()] = top_n(items);
                }
            }
        }

        let mut net_items = Vec::new();
        let mut rx_total = 0.0f64;
        let mut tx_total = 0.0f64;
        for (interface, data) in &self.networks {
            let rx = data.received() as f64 / elapsed;
            let tx = data.transmitted() as f64 / elapsed;
            rx_total += rx;
            tx_total += tx;
            if refresh_processes && rx + tx > 0.05 && !interface.is_empty() {
                net_items.push(CellItem {
                    id: interface.clone(),
                    label: interface.clone(),
                    value: rx + tx,
                });
            }
        }
        snapshot.net_rx_rate = rx_total;
        snapshot.net_tx_rate = tx_total;
        if refresh_processes {
            snapshot.items[MetricKind::Network.index()] = top_n(net_items);
        }

        let mut system_disk_read = 0u64;
        let mut system_disk_write = 0u64;
        for disk in self.disks.iter() {
            let usage = disk.usage();
            system_disk_read = system_disk_read.saturating_add(usage.read_bytes);
            system_disk_write = system_disk_write.saturating_add(usage.written_bytes);
        }
        snapshot.disk_read_rate = system_disk_read as f64 / elapsed;
        snapshot.disk_write_rate = system_disk_write as f64 / elapsed;
        snapshot.disk_used_percent = disk_used_percent(&self.disks);

        // The detail panel can only open a cell that is in one of the metric
        // lists above, so detailed strings (command, executable, cwd and
        // user) are collected only for those top items instead of every
        // process on the machine. While cells are paused, only the focused
        // process is refreshed.
        let mut detail_pids = Vec::new();
        if refresh_processes {
            for item in snapshot.items.iter().flatten() {
                if let Some(pid) = item
                    .id
                    .strip_prefix("pid:")
                    .and_then(|pid| pid.parse::<u32>().ok())
                {
                    detail_pids.push(Pid::from_u32(pid));
                }
            }
        }
        if let Some(pid) = focus_pid {
            detail_pids.push(Pid::from_u32(pid));
        }
        detail_pids.sort_by_key(|pid| pid.as_u32());
        detail_pids.dedup();
        let mut process_details = HashMap::new();
        for pid in detail_pids {
            if let Some(detail) = self.process_detail(pid, cores, process_elapsed) {
                process_details.insert(detail.id.clone(), detail);
            }
        }
        snapshot.processes = process_details;

        #[cfg(all(target_os = "windows", target_pointer_width = "64"))]
        if let Some(rows) = &native_processes {
            for detail in snapshot.processes.values_mut() {
                if let Some(row) = rows.iter().find(|row| row.pid == detail.pid) {
                    detail.cpu_percent = row.cpu_percent as f32;
                }
            }
        }

        snapshot
    }

    fn process_detail(&self, pid: Pid, cores: f64, elapsed: f64) -> Option<ProcessDetails> {
        let process = self.system.process(pid)?;
        let id = pid_key(pid);
        let parent = process.parent();
        let user = process
            .user_id()
            .and_then(|user_id| self.users.get_user_by_id(user_id))
            .map(|user| user.name().to_string());
        Some(ProcessDetails {
            id,
            pid: pid.as_u32(),
            name: process_name(pid, process),
            executable: process.exe().map(|path| path.display().to_string()),
            command: process
                .cmd()
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" "),
            working_directory: process.cwd().map(|path| path.display().to_string()),
            parent_pid: parent.map(Pid::as_u32),
            parent_name: parent
                .and_then(|parent| self.system.process(parent))
                .map(|parent| parent.name().to_string_lossy().into_owned()),
            user,
            status: format!("{:?}", process.status()),
            start_time: process.start_time(),
            run_time: process.run_time(),
            cpu_percent: process.cpu_usage().max(0.0) / cores as f32,
            cpu_time_ms: process.accumulated_cpu_time(),
            memory_bytes: process.memory(),
            virtual_memory_bytes: process.virtual_memory(),
            disk_read_rate: process.disk_usage().read_bytes as f64 / elapsed,
            disk_write_rate: process.disk_usage().written_bytes as f64 / elapsed,
            disk_total_read_bytes: process.disk_usage().total_read_bytes,
            disk_total_written_bytes: process.disk_usage().total_written_bytes,
            tasks: process.tasks().map(|tasks| tasks.len()),
        })
    }
}

fn process_refresh_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
        .with_cpu()
        .with_memory()
        .with_disk_usage()
        .with_user(UpdateKind::OnlyIfNotSet)
        .with_cmd(UpdateKind::OnlyIfNotSet)
        .with_exe(UpdateKind::OnlyIfNotSet)
        .with_cwd(UpdateKind::OnlyIfNotSet)
}

fn pid_key(pid: Pid) -> String {
    format!("pid:{}", pid.as_u32())
}

fn process_name(pid: Pid, process: &sysinfo::Process) -> String {
    let name = process.name().to_string_lossy().trim().to_string();
    if name.is_empty() {
        format!("process {}", pid.as_u32())
    } else {
        name
    }
}

fn disk_used_percent(disks: &Disks) -> f64 {
    let total: f64 = disks.iter().map(|d| d.total_space() as f64).sum();
    let available: f64 = disks.iter().map(|d| d.available_space() as f64).sum();
    if total <= 0.0 {
        0.0
    } else {
        ((total - available) / total * 100.0).clamp(0.0, 100.0)
    }
}

/// Ends a process immediately. Processes owned by another user, or system
/// protected processes, may refuse the signal.
pub fn kill_process(pid: u32) -> Result<(), String> {
    if pid == 0 {
        return Err("Invalid process id".to_string());
    }
    let mut system = System::new();
    let target = Pid::from_u32(pid);
    system.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
    let Some(process) = system.process(target) else {
        return Err(format!("Process {pid} is no longer running"));
    };
    if process.kill() {
        Ok(())
    } else {
        Err(format!("Could not end process {pid}"))
    }
}

/// Ends the top-level application that owns `pid`, including its descendants.
///
/// The walk up the parent chain stops at system shells, desktop shells, and
/// terminal sessions so that ending an application cannot accidentally take
/// down the desktop or the terminal that launched it. CMND itself is never
/// allowed to be part of the tree.
pub fn kill_app(pid: u32) -> Result<(), String> {
    if pid == 0 {
        return Err("Invalid process id".to_string());
    }
    if pid == std::process::id() {
        return Err("CMND cannot end its own process.".to_string());
    }
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    let target = Pid::from_u32(pid);
    if system.process(target).is_none() {
        return Err(format!("Process {pid} is no longer running"));
    }
    let root = app_root(&system, target);
    let Some(root_process) = system.process(root) else {
        return Err(format!("Process {} is no longer running", root.as_u32()));
    };
    let root_name = process_name_key(root_process.name());
    if root.as_u32() <= 1 || is_protected_process(&root_name) {
        return Err("Refusing to end a system process.".to_string());
    }
    let members = app_tree(&system, root);
    if members
        .iter()
        .any(|(member, _)| member.as_u32() == std::process::id())
    {
        return Err("Ending the entire app would also end CMND.".to_string());
    }

    if !root_process.kill() {
        return Err(format!("Could not end process {}", root.as_u32()));
    }
    let mut failed = Vec::new();
    for (member, _) in &members {
        if *member == root {
            continue;
        }
        if let Some(process) = system.process(*member) {
            if !process.kill() {
                failed.push(*member);
            }
        }
    }
    if !failed.is_empty() {
        let mut checker = System::new();
        checker.refresh_processes(ProcessesToUpdate::Some(&failed), true);
        let remaining = failed
            .iter()
            .filter(|pid| checker.process(**pid).is_some())
            .count();
        if remaining > 0 {
            return Err(format!(
                "Ended the app but {remaining} helper process(es) remain"
            ));
        }
    }
    Ok(())
}

fn app_root(system: &System, target: Pid) -> Pid {
    let mut root = target;
    for _ in 0..128 {
        let Some(process) = system.process(root) else {
            break;
        };
        let Some(parent) = process.parent() else {
            break;
        };
        if parent.as_u32() <= 1 {
            break;
        }
        let Some(parent_process) = system.process(parent) else {
            break;
        };
        if is_boundary_process(&process_name_key(parent_process.name())) {
            break;
        }
        let child_started = process.start_time();
        let parent_started = parent_process.start_time();
        if child_started > 0 && parent_started > 0 && parent_started > child_started {
            break;
        }
        root = parent;
    }
    root
}

fn app_tree(system: &System, root: Pid) -> Vec<(Pid, usize)> {
    let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for (pid, process) in system.processes() {
        if let Some(parent) = process.parent() {
            children.entry(parent).or_default().push(*pid);
        }
    }
    let mut members = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = vec![(root, 0usize)];
    while let Some((pid, depth)) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        members.push((pid, depth));
        if let Some(children) = children.get(&pid) {
            for child in children {
                stack.push((*child, depth + 1));
            }
        }
    }
    members.sort_by_key(|(pid, depth)| (*depth, pid.as_u32()));
    members
}

fn process_name_key(name: &OsStr) -> String {
    let lower = name.to_string_lossy().to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

fn is_protected_process(name: &str) -> bool {
    matches!(
        name,
        "launchd"
            | "kernel_task"
            | "finder"
            | "dock"
            | "windowserver"
            | "loginwindow"
            | "system"
            | "registry"
            | "memcompression"
            | "explorer"
            | "winlogon"
            | "wininit"
            | "services"
            | "lsass"
            | "csrss"
            | "smss"
            | "dwm"
            | "sihost"
            | "systemd"
            | "init"
            | "gnome-shell"
            | "plasmashell"
            | "mutter"
            | "kwin_x11"
            | "kwin_wayland"
            | "xorg"
            | "xwayland"
            | "sway"
            | "sshd"
    )
}

fn is_boundary_process(name: &str) -> bool {
    is_protected_process(name)
        || matches!(
            name,
            "sh" | "bash"
                | "zsh"
                | "fish"
                | "dash"
                | "ksh"
                | "csh"
                | "tcsh"
                | "cmd"
                | "powershell"
                | "pwsh"
                | "login"
                | "ssh"
                | "tmux"
                | "screen"
                | "terminal"
                | "iterm"
                | "iterm2"
                | "alacritty"
                | "kitty"
                | "wezterm"
                | "wezterm-gui"
                | "hyper"
                | "warp"
                | "gnome-terminal"
                | "gnome-terminal-server"
                | "konsole"
                | "xterm"
                | "xfce4-terminal"
                | "lxterminal"
                | "qterminal"
                | "windowsterminal"
                | "mintty"
                | "conemu64"
        )
}

/// Keeps the `MAX_ITEMS_PER_METRIC` largest items, largest first.
fn top_n(mut items: Vec<CellItem>) -> Vec<CellItem> {
    items.sort_by(|a, b| {
        b.value
            .partial_cmp(&a.value)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    items.truncate(MAX_ITEMS_PER_METRIC);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_n_sorts_desc_and_truncates() {
        let items = vec![
            CellItem {
                id: "a".into(),
                label: "a".into(),
                value: 1.0,
            },
            CellItem {
                id: "b".into(),
                label: "b".into(),
                value: 3.0,
            },
            CellItem {
                id: "c".into(),
                label: "c".into(),
                value: 2.0,
            },
        ];
        let result = top_n(items);
        assert_eq!(result.len(), 3);
        assert_eq!(result[0].id, "b");
        assert_eq!(result[1].id, "c");
        assert_eq!(result[2].id, "a");
    }

    #[test]
    fn top_n_truncates_to_limit() {
        let items: Vec<CellItem> = (0..100)
            .map(|i| CellItem {
                id: i.to_string(),
                label: i.to_string(),
                value: i as f64,
            })
            .collect();
        let result = top_n(items);
        assert_eq!(result.len(), MAX_ITEMS_PER_METRIC);
        assert_eq!(result[0].id, "99");
    }

    #[test]
    fn usage_fraction_reports_each_resource_total() {
        let mut snapshot = Snapshot::empty();
        snapshot.cpu_percent = 40.0;
        snapshot.memory_used_bytes = 8.0;
        snapshot.memory_total_bytes = 16.0;
        snapshot.disk_used_percent = 75.0;
        assert!((snapshot.usage_fraction(MetricKind::Cpu) - 0.4).abs() < 1e-5);
        assert!((snapshot.usage_fraction(MetricKind::Memory) - 0.5).abs() < 1e-5);
        assert!((snapshot.usage_fraction(MetricKind::Disk) - 0.75).abs() < 1e-5);
        assert_eq!(snapshot.usage_fraction(MetricKind::Network), 1.0);

        snapshot.cpu_percent = 140.0;
        snapshot.memory_total_bytes = 0.0;
        snapshot.disk_used_percent = -5.0;
        assert_eq!(snapshot.usage_fraction(MetricKind::Cpu), 1.0);
        assert_eq!(snapshot.usage_fraction(MetricKind::Memory), 0.0);
        assert_eq!(snapshot.usage_fraction(MetricKind::Disk), 0.0);
    }

    #[test]
    fn snapshot_items_for_indexes_by_metric() {
        let mut snapshot = Snapshot::empty();
        snapshot.items[MetricKind::Disk.index()].push(CellItem {
            id: "x".into(),
            label: "x".into(),
            value: 1.0,
        });
        assert!(snapshot.items_for(MetricKind::Cpu).is_empty());
        assert_eq!(snapshot.items_for(MetricKind::Disk).len(), 1);
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn sampler_produces_a_valid_snapshot() {
        let mut sampler = Sampler::new();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let snapshot = sampler.refresh(std::time::Duration::from_secs(1));
        assert!(snapshot.memory_total_bytes > 0.0);
        assert!(snapshot.cpu_percent >= 0.0);
        assert!(snapshot.disk_used_percent >= 0.0 && snapshot.disk_used_percent <= 100.0);
        // A memory list should be populated with sane values.
        for item in snapshot.items_for(MetricKind::Memory) {
            assert!(item.value >= 0.0);
            assert!(!item.id.is_empty());
        }
        // Second refresh: per-process CPU becomes meaningful.
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let second = sampler.refresh(std::time::Duration::from_secs(1));
        assert!(second.net_rx_rate >= 0.0 && second.net_tx_rate >= 0.0);
        assert!(second.disk_read_rate >= 0.0);
        // Per-process CPU is normalized to the whole machine: the sum of
        // all cells never exceeds 100%.
        let sum: f64 = second
            .items_for(MetricKind::Cpu)
            .iter()
            .map(|item| item.value)
            .sum();
        assert!(
            sum <= 100.5,
            "per-process CPU cells sum to {}% (should be <= 100%)",
            sum
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn card_only_refresh_skips_process_lists_but_keeps_system_totals() {
        let mut sampler = Sampler::new();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let snapshot = sampler.refresh_with(std::time::Duration::from_secs(1), false, None);
        assert!(snapshot.items.iter().all(Vec::is_empty));
        assert!(snapshot.processes.is_empty());
        assert!(snapshot.memory_total_bytes > 0.0);
        assert!(snapshot.cpu_percent >= 0.0);

        let self_pid = std::process::id();
        let focused =
            sampler.refresh_with(std::time::Duration::from_secs(1), false, Some(self_pid));
        assert!(focused.items.iter().all(Vec::is_empty));
        assert!(focused.process(&format!("pid:{self_pid}")).is_some());
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn process_details_are_limited_to_metric_items() {
        let mut sampler = Sampler::new();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let snapshot = sampler.refresh(std::time::Duration::from_secs(1));
        let item_ids: std::collections::HashSet<&str> = snapshot
            .items
            .iter()
            .flatten()
            .map(|item| item.id.as_str())
            .collect();
        for id in snapshot.processes.keys() {
            assert!(item_ids.contains(id.as_str()), "{id} is not a shown item");
        }
    }

    #[cfg(unix)]
    #[test]
    fn process_details_are_populated_and_kill_ends_a_child() {
        use std::process::Command;

        let mut sampler = Sampler::new();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let snapshot = sampler.refresh(std::time::Duration::from_secs(1));
        let detail = snapshot
            .processes
            .values()
            .find(|detail| !detail.name.is_empty() && !detail.command.is_empty())
            .expect("a visible process detail");
        assert!(!detail.name.is_empty());
        assert!(!detail.status.is_empty());
        assert!(detail.memory_bytes > 0);
        assert!(!detail.command.is_empty());

        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        kill_process(child.id()).unwrap();
        assert!(!child.wait().unwrap().success());
        assert!(kill_process(0).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn killing_an_app_ends_its_helper_tree() {
        use std::process::Command;

        let base = format!("/tmp/cmnd-kill-tree-{}", std::process::id());
        let target_file = format!("{base}-target");
        let child_file = format!("{base}-child");
        let _ = std::fs::remove_file(&target_file);
        let _ = std::fs::remove_file(&child_file);
        let script = format!(
            "sh -c 'sleep 60 & echo $! > {child_file}; wait' & echo $! > {target_file}; wait"
        );
        let mut outer = Command::new("sh")
            .arg("-c")
            .arg(script)
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let read_pid = |path: &str| {
            std::fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let (target, child) = loop {
            if let (Some(target), Some(child)) = (read_pid(&target_file), read_pid(&child_file)) {
                break (target, child);
            }
            if std::time::Instant::now() >= deadline {
                panic!("helper processes did not start");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let result = kill_app(target);
        if let Err(error) = result {
            let _ = kill_process(target);
            let _ = kill_process(child);
            let _ = outer.kill();
            let _ = outer.wait();
            let _ = std::fs::remove_file(&target_file);
            let _ = std::fs::remove_file(&child_file);
            panic!("kill_app failed: {error}");
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let mut system = System::new();
            system.refresh_processes(
                ProcessesToUpdate::Some(&[Pid::from_u32(target), Pid::from_u32(child)]),
                true,
            );
            let gone = system.process(Pid::from_u32(target)).is_none()
                && system.process(Pid::from_u32(child)).is_none();
            if gone || std::time::Instant::now() >= deadline {
                assert!(gone, "target or helper still running");
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = outer.kill();
        let _ = outer.wait();
        let _ = std::fs::remove_file(&target_file);
        let _ = std::fs::remove_file(&child_file);
        assert!(kill_app(0).is_err());
        assert!(kill_app(std::process::id()).is_err());
    }
}
