//! How busy the GPU's video encoder is, and how much of it other programs use (live-diagnostics
//! spec 3.4): Windows' "GPU Engine" counters of type VideoEncode, any vendor.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::System::Performance::{PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW};
use windows::core::{PCWSTR, w};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EncoderUse {
    pub total: f64,
    pub others: f64,
}

/// Instances look like `pid_1234_luid_0x00000000_0x0000E1E5_phys_0_eng_6_engtype_VideoEncode`.
/// Per engine (everything after the pid) the processes add up. The answer is the engine `own`
/// (this run's FFmpeg) works on, or the busiest one while it isn't on any yet (another GPU's
/// encoder, a laptop's iGPU, must not stand for the one the stream uses), with what processes
/// other than `own` use of it. None with no instance.
pub fn summarize(samples: &[(String, f64)], own: u32) -> Option<EncoderUse> {
    // engine -> (total, others, own's share)
    let mut engines: HashMap<&str, (f64, f64, f64)> = HashMap::new();
    for (name, value) in samples {
        let Some((pid, engine)) = name.strip_prefix("pid_").and_then(|rest| rest.split_once('_')) else { continue };
        let e = engines.entry(engine).or_default();
        e.0 += value;
        if pid.parse::<u32>().ok() == Some(own) {
            e.2 += value;
        } else {
            e.1 += value;
        }
    }
    let mine = engines.values().copied().filter(|e| e.2 > 0.0).max_by(|a, b| a.2.total_cmp(&b.2));
    mine.or_else(|| engines.values().copied().max_by(|a, b| a.0.total_cmp(&b.0)))
        .map(|(total, others, _)| EncoderUse { total: total.clamp(0.0, 100.0), others: others.clamp(0.0, 100.0) })
}

/// Samples every 2 s on a thread of its own until dropped.
pub struct GpuUse {
    latest: Arc<Mutex<Option<EncoderUse>>>,
    stop: Arc<AtomicBool>,
}

impl GpuUse {
    pub fn start(own: u32) -> GpuUse {
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopped) = (latest.clone(), stop.clone());
        std::thread::spawn(move || {
            let Some(query) = Query::open() else { return };
            while !stopped.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(2));
                *shared.lock().unwrap() = query.read().and_then(|v| summarize(&v, own));
            }
        });
        GpuUse { latest, stop }
    }

    pub fn latest(&self) -> Option<EncoderUse> {
        *self.latest.lock().unwrap()
    }
}

impl Drop for GpuUse {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// One PDH query with the wildcard counter: new processes show up on each collect.
struct Query {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl Query {
    fn open() -> Option<Query> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut counter = PDH_HCOUNTER::default();
            if PdhAddEnglishCounterW(query, w!("\\GPU Engine(*engtype_VideoEncode)\\Utilization Percentage"), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            PdhCollectQueryData(query); // a rate needs two samples: this one only anchors
            Some(Query { query, counter })
        }
    }

    fn read(&self) -> Option<Vec<(String, f64)>> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let (mut size, mut count) = (0u32, 0u32);
            let first = PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
            if first == 0 {
                return Some(Vec::new());
            }
            if first != PDH_MORE_DATA {
                return None;
            }
            // 8-byte aligned: the items hold f64s and pointers.
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            let items = buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
                return None;
            }
            let items = std::slice::from_raw_parts(items, count as usize);
            // Anything but valid or new data is a process that just left.
            Some(items.iter().filter(|i| matches!(i.FmtValue.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)).map(|i| (i.szName.to_string().unwrap_or_default(), i.FmtValue.Anonymous.doubleValue)).collect())
        }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENC: &str = "luid_0x00000000_0x0000E1E5_phys_0_eng_6_engtype_VideoEncode";

    #[test]
    fn the_busiest_engine_with_what_others_use_of_it() {
        let samples = vec![
            (format!("pid_100_{ENC}"), 55.0), // our FFmpeg
            (format!("pid_200_{ENC}"), 20.0), // OBS's replay buffer
            ("pid_200_luid_0x00000000_0x0000E1E5_phys_0_eng_7_engtype_VideoEncode".to_string(), 3.0),
        ];
        assert_eq!(summarize(&samples, 100), Some(EncoderUse { total: 75.0, others: 20.0 }));
        assert_eq!(summarize(&samples, 999), Some(EncoderUse { total: 75.0, others: 75.0 }), "FFmpeg not on it yet");
        let igpu = vec![
            (format!("pid_100_{ENC}"), 40.0),
            ("pid_300_luid_0x00000000_0x00009999_phys_0_eng_2_engtype_VideoEncode".to_string(), 50.0),
        ];
        assert_eq!(summarize(&igpu, 100), Some(EncoderUse { total: 40.0, others: 0.0 }), "FFmpeg's engine, not a busier one elsewhere");
    }

    #[test]
    fn nothing_to_read_is_none_and_values_are_clamped() {
        assert_eq!(summarize(&[], 1), None);
        assert_eq!(summarize(&[("garbage".into(), 50.0)], 1), None);
        let over = vec![(format!("pid_1_{ENC}"), 70.0), (format!("pid_2_{ENC}"), 45.0)];
        assert_eq!(summarize(&over, 1), Some(EncoderUse { total: 100.0, others: 45.0 }));
    }

    #[test]
    fn the_counters_open_and_read_without_panicking() {
        // Any result is fine (a CI runner may have no GPU counters); the calls must not crash.
        let _ = Query::open().map(|q| q.read());
    }
}
