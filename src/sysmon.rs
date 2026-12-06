//! CPU/memory history for the statusbar sparkline; Linux reads `/proc`, other OSes stay empty.

use std::collections::VecDeque;

/// Samples kept: at one sample per 500 ms this is the last 30 s.
pub const HISTORY: usize = 60;

/// Ring buffers of percent values; empty until the first successful sample.
#[derive(Default)]
pub struct Sysmon {
    cpu: VecDeque<f32>,
    mem: VecDeque<f32>,
    prev_total: u64,
    prev_idle: u64,
}

impl Sysmon {
    /// Read one local sample; a failed read leaves the history untouched.
    pub fn sample(&mut self) {
        for path in ["/proc/stat", "/proc/meminfo"] {
            if let Ok(text) = std::fs::read_to_string(path) {
                self.feed(&text);
            }
        }
    }

    /// Parse a `/proc` dump (`/proc/stat` or `/proc/meminfo`, or both concatenated,
    /// which is what the SSH worker sends); unrecognized text is ignored.
    pub fn feed(&mut self, text: &str) {
        if let Some((total, idle)) = cpu_times(text) {
            let total_delta = total.saturating_sub(self.prev_total);
            let idle_delta = idle.saturating_sub(self.prev_idle);
            // The first sample has no previous tick, so it carries no percentage.
            if self.prev_total != 0 && total_delta > 0 {
                let busy = (total_delta - idle_delta) as f32 / total_delta as f32 * 100.0;
                push(&mut self.cpu, busy);
            }
            self.prev_total = total;
            self.prev_idle = idle;
        }
        if let Some(percent) = mem_percent(text) {
            push(&mut self.mem, percent);
        }
    }

    pub fn cpu(&self) -> &VecDeque<f32> {
        &self.cpu
    }

    pub fn mem(&self) -> &VecDeque<f32> {
        &self.mem
    }
}

fn push(ring: &mut VecDeque<f32>, percent: f32) {
    if ring.len() == HISTORY {
        ring.pop_front();
    }
    ring.push_back(percent.clamp(0.0, 100.0));
}

/// First line of `/proc/stat`: total jiffies + idle (idle + iowait).
fn cpu_times(stat: &str) -> Option<(u64, u64)> {
    let mut fields = stat.lines().next()?.split_whitespace();
    if fields.next() != Some("cpu") {
        return None;
    }
    let mut total = 0;
    let mut idle = 0;
    for (index, field) in fields.enumerate() {
        let ticks: u64 = field.parse().ok()?;
        total += ticks;
        if index == 3 || index == 4 {
            idle += ticks;
        }
    }
    Some((total, idle))
}

/// `MemAvailable` over `MemTotal`, the same number `free` shows.
fn mem_percent(info: &str) -> Option<f32> {
    let mut total = None;
    let mut available = None;
    for line in info.lines() {
        if let Some(value) = line.strip_prefix("MemTotal:") {
            total = kb(value);
        } else if let Some(value) = line.strip_prefix("MemAvailable:") {
            available = kb(value);
        }
    }
    let total = total?;
    let available = available?;
    (total > 0).then(|| total.saturating_sub(available) as f32 / total as f32 * 100.0)
}

fn kb(field: &str) -> Option<u64> {
    field.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_times_count_idle_and_iowait() {
        // user nice system idle iowait irq softirq steal guest guest_nice
        let (total, idle) = cpu_times("cpu  100 0 100 1000 500 0 0 0 0 0\n").unwrap();
        assert_eq!(total, 1700);
        assert_eq!(idle, 1500);
        assert_eq!(cpu_times("nope\n"), None);
    }

    #[test]
    fn mem_percent_uses_available_not_free() {
        let info = "MemTotal:       8000 kB\nMemFree:         500 kB\nMemAvailable:   4000 kB\n";
        assert_eq!(mem_percent(info), Some(50.0));
        assert_eq!(mem_percent("MemTotal: 0 kB\nMemAvailable: 0 kB\n"), None);
        assert_eq!(mem_percent("nothing here\n"), None);
    }

    #[test]
    fn feed_parses_both_proc_files_at_once() {
        let mut sysmon = Sysmon::default();
        sysmon.feed("cpu 100 0 0 1000 0 0 0 0 0 0\n");
        // This is the shape the SSH worker sends: one dump with both files.
        sysmon.feed("cpu 200 0 0 1100 0 0 0 0 0 0\nMemTotal: 8000 kB\nMemAvailable: 6000 kB\n");
        assert_eq!(sysmon.cpu().back().copied(), Some(50.0));
        assert_eq!(sysmon.mem().back().copied(), Some(25.0));
    }

    #[test]
    fn ring_keeps_the_last_samples_and_clamps() {
        let mut sysmon = Sysmon::default();
        // `sample` reads `/proc`; feed the same parser through a ring instead.
        for _ in 0..HISTORY {
            push(&mut sysmon.cpu, 10.0);
        }
        push(&mut sysmon.cpu, 120.0);
        assert_eq!(sysmon.cpu.len(), HISTORY);
        assert_eq!(sysmon.cpu.back(), Some(&100.0));
    }
}
