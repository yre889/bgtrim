// engine.rs —— 后台采样/调度线程：与界面解耦，界面不刷新时几乎不耗资源

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::sys::{self, MemInfo, ProcRow};

#[derive(Clone, PartialEq)]
pub struct Config {
    pub auto: bool,
    pub interval: f32,
    pub min_mb: f32,
    pub idle_cpu: f32,
    pub avail_below: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            auto: true,
            interval: 180.0,
            min_mb: 300.0,
            idle_cpu: 1.0,
            avail_below: 30.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Level {
    Info,
    Good,
    Warn,
    Bad,
}

#[derive(Clone)]
pub struct LogItem {
    pub time: String,
    pub text: String,
    pub level: Level,
}

#[derive(Clone)]
pub struct Snapshot {
    pub info: MemInfo,
    pub rows: Vec<ProcRow>,
    pub history: Vec<f32>,
    pub peak: f32,
    pub avg: f32,
    pub log: Vec<LogItem>,
    pub freed: u64,
    pub sweeps: u32,
    pub next_in: f32,
    pub self_mb: f32,
    pub cfg: Config,
    pub ignored: Vec<String>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            info: MemInfo::default(),
            rows: Vec::new(),
            history: Vec::new(),
            peak: 0.0,
            avg: 0.0,
            log: Vec::new(),
            freed: 0,
            sweeps: 0,
            next_in: 0.0,
            self_mb: 0.0,
            cfg: Config::default(),
            ignored: Vec::new(),
        }
    }
}

pub type Shared = Arc<Mutex<Arc<Snapshot>>>;

fn cfg_path() -> Option<std::path::PathBuf> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    Some(std::path::Path::new(&base).join("bgtrim").join("config.txt"))
}

/// 读取上次保存的参数（没有则用默认值）
pub fn load_config() -> Config {
    let mut cfg = Config::default();
    let Some(path) = cfg_path() else { return cfg };
    let Ok(text) = std::fs::read_to_string(path) else {
        return cfg;
    };
    for line in text.lines() {
        let mut it = line.splitn(2, '=');
        let (Some(k), Some(v)) = (it.next(), it.next()) else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "auto" => cfg.auto = v == "1",
            "interval" => cfg.interval = v.parse().unwrap_or(cfg.interval),
            "min_mb" => cfg.min_mb = v.parse().unwrap_or(cfg.min_mb),
            "idle_cpu" => cfg.idle_cpu = v.parse().unwrap_or(cfg.idle_cpu),
            "avail_below" => cfg.avail_below = v.parse().unwrap_or(cfg.avail_below),
            _ => {}
        }
    }
    cfg
}

pub fn save_config(cfg: &Config) {
    let Some(path) = cfg_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = format!(
        "auto={}\ninterval={:.0}\nmin_mb={:.0}\nidle_cpu={:.1}\navail_below={:.0}\n",
        if cfg.auto { 1 } else { 0 },
        cfg.interval,
        cfg.min_mb,
        cfg.idle_cpu,
        cfg.avail_below
    );
    let _ = std::fs::write(path, text);
}

pub enum Cmd {
    Trim(u32),
    Sweep { force: bool },
    SetConfig(Config),
    Ignore(u32),
    ClearIgnore,
    Visible(bool),
    Reset,
}

fn now_hms() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let local = secs + 8 * 3600;
    format!(
        "{:02}:{:02}:{:02}",
        (local / 3600) % 24,
        (local / 60) % 60,
        local % 60
    )
}

pub fn spawn(rx: mpsc::Receiver<Cmd>, shared: Shared, notify: Arc<dyn Fn() + Send + Sync>) {
    thread::Builder::new()
        .name("bgtrim-engine".into())
        .spawn(move || run(rx, shared, notify))
        .ok();
}

fn run(rx: mpsc::Receiver<Cmd>, shared: Shared, notify: Arc<dyn Fn() + Send + Sync>) {
    let mut cfg = load_config();
    let mut history: VecDeque<f32> = VecDeque::new();
    let mut log: VecDeque<LogItem> = VecDeque::new();
    let mut prev_cpu: HashMap<u32, u64> = HashMap::new();
    let mut rows: Vec<ProcRow> = Vec::new();
    let mut ignored: HashSet<String> = HashSet::new();
    let mut next_sweep = Instant::now() + Duration::from_secs_f32(cfg.interval);
    let mut visible = true;
    let mut last_rows = Instant::now() - Duration::from_secs(3600);
    let mut last_sample = Instant::now();
    let mut freed: u64 = 0;
    let mut sweeps: u32 = 0;
    let mut last_self = Instant::now();

    log.push_front(LogItem {
        time: now_hms(),
        text: "引擎已启动，等待指令".into(),
        level: Level::Info,
    });

    loop {
        let tick = Instant::now();

        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Cmd::Trim(pid) => {
                    let name = rows
                        .iter()
                        .find(|r| r.pid == pid)
                        .map(|r| r.name.clone())
                        .unwrap_or_else(|| format!("PID {pid}"));
                    match sys::trim(pid) {
                        Some(res) if res.ok => {
                            freed += res.saved();
                            sweeps += 1;
                            push_log(
                                &mut log,
                                format!(
                                    "手动收缩 {}  {:.0} MB → {:.0} MB",
                                    name,
                                    res.before as f64 / 1048576.0,
                                    res.after as f64 / 1048576.0
                                ),
                                Level::Good,
                            );
                        }
                        _ => push_log(&mut log, format!("{} 收缩失败（权限不足）", name), Level::Bad),
                    }
                }
                Cmd::Sweep { force } => {
                    let info = sys::mem_info();
                    let (f, n, skipped) = sweep(&info, &rows, &cfg, &ignored, force, &mut log);
                    freed += f;
                    if n > 0 {
                        sweeps += 1;
                    }
                    let _ = skipped;
                    next_sweep = Instant::now() + Duration::from_secs_f32(cfg.interval);
                }
                Cmd::SetConfig(c) => {
                    let auto_before = cfg.auto;
                    cfg = c;
                    save_config(&cfg);
                    if cfg.auto && !auto_before {
                        next_sweep = Instant::now() + Duration::from_secs_f32(cfg.interval);
                        push_log(&mut log, "自动收缩已开启".into(), Level::Good);
                    } else if !cfg.auto && auto_before {
                        push_log(&mut log, "自动收缩已暂停".into(), Level::Info);
                    }
                }
                Cmd::Ignore(pid) => {
                    if let Some(r) = rows.iter().find(|r| r.pid == pid) {
                        let key = r.name.to_ascii_lowercase();
                        if ignored.insert(key) {
                            push_log(&mut log, format!("已忽略 {}", r.name), Level::Warn);
                        }
                    }
                }
                Cmd::ClearIgnore => {
                    ignored.clear();
                    push_log(&mut log, "已清空忽略名单".into(), Level::Info);
                }
                Cmd::Visible(v) => visible = v,
                Cmd::Reset => {
                    cfg = Config::default();
                    save_config(&cfg);
                    push_log(&mut log, "参数已恢复默认".into(), Level::Info);
                }
            }
        }

        let info = sys::mem_info();
        let used_pct = if info.total > 0.0 {
            (info.used() / info.total * 100.0) as f32
        } else {
            0.0
        };
        history.push_back(used_pct);
        while history.len() > 240 {
            history.pop_front();
        }

        let rows_interval = if visible { 2 } else { 10 };
        if last_rows.elapsed() >= Duration::from_secs(rows_interval) {
            let dt = last_sample.elapsed().as_secs_f64();
            let (r, m) = sys::list_processes(&prev_cpu, dt);
            rows = r;
            prev_cpu = m;
            last_sample = Instant::now();
            last_rows = Instant::now();
        }

        if cfg.auto && Instant::now() >= next_sweep {
            let (f, n, _) = sweep(&info, &rows, &cfg, &ignored, false, &mut log);
            freed += f;
            if n > 0 {
                sweeps += 1;
            }
            next_sweep = Instant::now() + Duration::from_secs_f32(cfg.interval);
        }

        let peak = history.iter().cloned().fold(0.0_f32, f32::max);
        let avg = if history.is_empty() {
            0.0
        } else {
            history.iter().sum::<f32>() / history.len() as f32
        };
        let next_in = if cfg.auto {
            next_sweep
                .saturating_duration_since(Instant::now())
                .as_secs_f32()
        } else {
            0.0
        };

        if last_self.elapsed() >= Duration::from_secs(90) {
            sys::trim_self();
            last_self = Instant::now();
        }

        let snap = Arc::new(Snapshot {
            info,
            rows: rows.clone(),
            history: history.iter().cloned().collect(),
            peak,
            avg,
            log: log.iter().cloned().collect(),
            freed,
            sweeps,
            next_in,
            self_mb: sys::self_mb(),
            cfg: cfg.clone(),
            ignored: ignored.iter().cloned().collect(),
        });
        if let Ok(mut guard) = shared.lock() {
            *guard = snap;
        }
        if visible {
            notify();
        }

        let elapsed = tick.elapsed();
        let sleep = Duration::from_millis(1000).saturating_sub(elapsed);
        thread::sleep(sleep.max(Duration::from_millis(120)));
    }
}

fn push_log(log: &mut VecDeque<LogItem>, text: String, level: Level) {
    log.push_front(LogItem {
        time: now_hms(),
        text,
        level,
    });
    while log.len() > 60 {
        log.pop_back();
    }
}

fn sweep(
    info: &MemInfo,
    rows: &[ProcRow],
    cfg: &Config,
    ignored: &HashSet<String>,
    force: bool,
    log: &mut VecDeque<LogItem>,
) -> (u64, usize, usize) {
    if !force && info.avail_pct() >= cfg.avail_below as f64 {
        push_log(
            log,
            format!(
                "可用 {:.0}% 高于阈值 {:.0}%，本轮跳过",
                info.avail_pct(),
                cfg.avail_below
            ),
            Level::Info,
        );
        return (0, 0, 0);
    }

    let targets: Vec<&ProcRow> = rows
        .iter()
        .filter(|r| {
            !r.protected
                && !r.foreground
                && !ignored.contains(&r.name.to_ascii_lowercase())
                && (r.ws as f64 / 1048576.0) >= cfg.min_mb as f64
                && r.cpu <= cfg.idle_cpu as f64
        })
        .collect();

    if targets.is_empty() {
        push_log(log, "没有符合条件的后台进程".into(), Level::Info);
        return (0, 0, 0);
    }

    let mut freed = 0u64;
    let mut done = 0usize;
    for t in &targets {
        if let Some(res) = sys::trim(t.pid) {
            if res.ok {
                freed += res.saved();
                done += 1;
                push_log(
                    log,
                    format!(
                        "{}  {:.0} MB → {:.0} MB",
                        t.name,
                        res.before as f64 / 1048576.0,
                        res.after as f64 / 1048576.0
                    ),
                    Level::Good,
                );
            }
        }
    }
    push_log(
        log,
        format!(
            "本轮 {} 个进程，回收 {:.0} MB",
            done,
            freed as f64 / 1048576.0
        ),
        Level::Info,
    );
    (freed, done, 0)
}
