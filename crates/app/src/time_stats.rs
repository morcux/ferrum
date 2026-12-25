//! Time spent per project. A project's clock runs while its window is in
//! front and gets input; without any for [`IDLE`] it pauses. The totals per
//! day are in `~/.config/ferrum/time.json`, shared by all ferrum processes.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use chrono::{Days, NaiveDate};
use gpui::{App, Global};

const IDLE: Duration = Duration::from_secs(5 * 60);
/// How often the counted time is written down.
pub const FLUSH_EVERY: Duration = Duration::from_secs(30);

pub fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// What the clock has counted, apart from any file or window.
#[derive(Default)]
struct Clock {
    /// Last input, `None` while paused; and up to when time was counted.
    running: Option<(Instant, Instant)>,
    counted: Duration,
}

impl Clock {
    fn advance(&mut self, now: Instant) {
        if let Some((input, until)) = &mut self.running {
            let end = now.min(*input + IDLE);
            self.counted += end.saturating_duration_since(*until);
            *until = end.max(*until);
            if now >= *input + IDLE {
                self.running = None;
            }
        }
    }

    fn input(&mut self, now: Instant) {
        self.advance(now);
        let until = self.running.map_or(now, |(_, until)| until);
        self.running = Some((now, until));
    }

    fn pause(&mut self, now: Instant) {
        self.advance(now);
        self.running = None;
    }

    /// Takes the whole seconds counted so far; the rest stays.
    fn take_secs(&mut self) -> u64 {
        let secs = self.counted.as_secs();
        self.counted -= Duration::from_secs(secs);
        secs
    }
}

/// The clock of one window's project.
pub struct Tracker {
    root: PathBuf,
    file: PathBuf,
    clock: Clock,
}

pub type SharedTracker = Rc<RefCell<Tracker>>;

/// The trackers to write down when the process exits.
#[derive(Default)]
struct Trackers(Vec<Weak<RefCell<Tracker>>>);

impl Global for Trackers {}

impl Tracker {
    pub fn start(root: &Path, cx: &mut App) -> SharedTracker {
        let tracker = Rc::new(RefCell::new(Self {
            root: root.to_path_buf(),
            file: path(),
            clock: Clock::default(),
        }));
        let all = &mut cx.default_global::<Trackers>().0;
        all.retain(|t| t.strong_count() > 0);
        all.push(Rc::downgrade(&tracker));
        tracker
    }

    pub fn input(&mut self) {
        self.clock.input(Instant::now());
    }

    pub fn pause(&mut self) {
        self.clock.pause(Instant::now());
    }

    /// Writes down the time counted since the last call.
    pub fn flush(&mut self) {
        self.clock.advance(Instant::now());
        let secs = self.clock.take_secs();
        if secs > 0 && add(&self.file, today(), &self.root, secs).is_err() {
            self.clock.counted += Duration::from_secs(secs);
        }
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        self.flush();
    }
}

pub fn flush_all(cx: &App) {
    if let Some(all) = cx.try_global::<Trackers>() {
        for tracker in all.0.iter().filter_map(Weak::upgrade) {
            tracker.borrow_mut().flush();
        }
    }
}

/// Seconds per project root, per local day.
#[derive(Default)]
pub struct Log(BTreeMap<NaiveDate, BTreeMap<PathBuf, u64>>);

fn path() -> PathBuf {
    crate::config::dir().join("time.json")
}

fn add(file: &Path, day: NaiveDate, root: &Path, secs: u64) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lock = std::fs::File::create(file.with_extension("lock"))?;
    lock.lock()?;
    let mut log = match std::fs::read_to_string(file) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(days) => Log(days),
            // damaged: start over, but keep it for a look
            Err(_) => {
                std::fs::rename(file, file.with_extension("damaged.json"))?;
                Log::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Log::default(),
        Err(e) => return Err(e),
    };
    *log.0
        .entry(day)
        .or_default()
        .entry(root.to_path_buf())
        .or_default() += secs;
    // renamed into place, so that a crash can't leave half a file
    let new = file.with_extension("new");
    std::fs::write(&new, serde_json::to_string_pretty(&log.0)?)?;
    std::fs::rename(&new, file)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Period {
    Today,
    Week,
    Month,
    All,
}

impl Period {
    pub const EVERY: [Period; 4] = [Period::Today, Period::Week, Period::Month, Period::All];

    pub fn label(self) -> &'static str {
        match self {
            Period::Today => "Today",
            Period::Week => "7 days",
            Period::Month => "30 days",
            Period::All => "All",
        }
    }

    /// The first day of the period that ends today.
    fn since(self, today: NaiveDate) -> NaiveDate {
        let back = match self {
            Period::Today => 0,
            Period::Week => 6,
            Period::Month => 29,
            Period::All => return NaiveDate::MIN,
        };
        today
            .checked_sub_days(Days::new(back))
            .unwrap_or(NaiveDate::MIN)
    }
}

impl Log {
    pub fn load() -> Self {
        Self::read(&path())
    }

    fn read(file: &Path) -> Self {
        std::fs::read_to_string(file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .map(Log)
            .unwrap_or_default()
    }

    pub fn on(&self, day: NaiveDate, root: &Path) -> u64 {
        self.0
            .get(&day)
            .and_then(|d| d.get(root))
            .copied()
            .unwrap_or(0)
    }

    /// Projects with their seconds in the period, most time first.
    pub fn projects(&self, period: Period, today: NaiveDate) -> Vec<(PathBuf, u64)> {
        let mut sums: BTreeMap<&PathBuf, u64> = BTreeMap::new();
        for (root, secs) in self.0.range(period.since(today)..).flat_map(|(_, d)| d) {
            *sums.entry(root).or_default() += secs;
        }
        let mut list: Vec<_> = sums.into_iter().map(|(p, s)| (p.clone(), s)).collect();
        list.sort_by_key(|(_, secs)| std::cmp::Reverse(*secs));
        list
    }
}

pub fn format_secs(secs: u64) -> String {
    match (secs / 3600, secs / 60 % 60) {
        (0, 0) => "<1m".into(),
        (0, m) => format!("{m}m"),
        (h, m) => format!("{h}h {m:02}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Clock, Log, Period, add, format_secs};
    use chrono::NaiveDate;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
    }

    #[test]
    fn clock_pauses_without_input() {
        let t = Instant::now();
        let at = |secs| t + Duration::from_secs(secs);
        let mut c = Clock::default();
        c.advance(at(5));
        assert_eq!(c.take_secs(), 0, "nothing before the first input");
        c.input(at(10));
        c.input(at(70));
        c.advance(at(100));
        assert_eq!(c.take_secs(), 90);
        // the last input was at 70: counts until 370
        c.advance(at(1000));
        c.advance(at(2000));
        assert_eq!(c.take_secs(), 270);
        c.input(at(3000));
        c.pause(at(3020));
        c.input(at(3100));
        c.advance(at(3105));
        assert_eq!(c.take_secs(), 25, "another window was in front for 80 s");
    }

    #[test]
    fn a_late_input_counts_only_up_to_the_pause() {
        let t = Instant::now();
        let mut c = Clock::default();
        c.input(t);
        c.input(t + Duration::from_secs(3600));
        assert_eq!(c.take_secs(), 300);
    }

    #[test]
    fn sums_by_period() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("time.json");
        let (a, b) = (Path::new("/p/a"), Path::new("/p/b"));
        add(&file, day(1), a, 1000).unwrap();
        add(&file, day(19), a, 100).unwrap();
        add(&file, day(25), a, 10).unwrap();
        add(&file, day(25), a, 5).unwrap();
        add(&file, day(25), b, 20).unwrap();
        let log = Log::read(&file);
        assert_eq!(log.on(day(25), a), 15);
        let of = |p| log.projects(p, day(25));
        let (a, b) = (PathBuf::from(a), PathBuf::from(b));
        assert_eq!(of(Period::Today), [(b.clone(), 20), (a.clone(), 15)]);
        assert_eq!(of(Period::Week), [(a.clone(), 115), (b.clone(), 20)]);
        assert_eq!(of(Period::Month), [(a.clone(), 1115), (b.clone(), 20)]);
        assert_eq!(of(Period::All), of(Period::Month));
    }

    #[test]
    fn writers_do_not_lose_each_others_time() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("time.json");
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| (0..25).for_each(|_| add(&file, day(25), Path::new("/p"), 1).unwrap()));
            }
        });
        assert_eq!(Log::read(&file).on(day(25), Path::new("/p")), 100);
    }

    #[test]
    fn a_damaged_file_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("time.json");
        std::fs::write(&file, "{ half").unwrap();
        add(&file, day(25), Path::new("/p"), 7).unwrap();
        assert_eq!(Log::read(&file).on(day(25), Path::new("/p")), 7);
        let kept = std::fs::read_to_string(dir.path().join("time.damaged.json")).unwrap();
        assert_eq!(kept, "{ half");
    }

    #[test]
    fn durations() {
        assert_eq!(format_secs(59), "<1m");
        assert_eq!(format_secs(720), "12m");
        assert_eq!(format_secs(7500), "2h 05m");
    }
}
