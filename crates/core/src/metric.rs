#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum MetricKind {
    Cpu,
    Memory,
    Network,
    Disk,
}

pub const METRIC_KINDS: [MetricKind; 4] = [
    MetricKind::Cpu,
    MetricKind::Memory,
    MetricKind::Network,
    MetricKind::Disk,
];

impl MetricKind {
    pub fn title(self) -> &'static str {
        match self {
            MetricKind::Cpu => "CPU",
            MetricKind::Memory => "Memory",
            MetricKind::Network => "Network",
            MetricKind::Disk => "Disk",
        }
    }

    pub fn index(self) -> usize {
        match self {
            MetricKind::Cpu => 0,
            MetricKind::Memory => 1,
            MetricKind::Network => 2,
            MetricKind::Disk => 3,
        }
    }
}

/// One entry of the cell view: a process for CPU/Memory/Disk,
/// or a network interface for Network (per-process network usage is not
/// available cross-platform via sysinfo).
#[derive(Clone, Debug, PartialEq)]
pub struct CellItem {
    /// Stable identity across samples, used for animation continuity.
    pub id: String,
    /// Short display label (process name or interface name).
    pub label: String,
    /// The metric value; cell area is proportional to it.
    pub value: f64,
}
