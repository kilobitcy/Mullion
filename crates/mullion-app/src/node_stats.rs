//! F298:节点状态(内存 / 磁盘 / 出口国家;F307 加 CPU)。命令、解析、调度、显示,全是纯函数;
//! 唯一有状态的是 [`StatsCell`] —— 后台 task 写、事件循环读的共享格子,
//! 同 `remote_bootstrap::BootstrapFlags` 的跨线程模式。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SAMPLE_EVERY: Duration = Duration::from_secs(10);
pub const COUNTRY_EVERY: Duration = Duration::from_secs(300);
/// F382:手动刷新转圈的硬上限。
pub const SPIN_CAP: Duration = Duration::from_secs(30);
/// exec 整体超时。挂住的 exec 不超时的话 `busy` 永远置着,这条连接从此不再采样。
pub const EXEC_TIMEOUT: Duration = Duration::from_secs(15);
pub const WARN_PCT: u8 = 90;

/// 内存 + 磁盘一次取完。输出两行:`mem <total_kb> <avail_kb>` / `disk <used_kb> <avail_kb>`。
/// 没有 `/proc/meminfo`(非 Linux)时第一行不出现 → 内存那格省掉。
/// `LC_ALL=C`:df 的表头/数字格式跟着 locale 走。
///
/// F307:再带一行 `/proc/stat` 的 `cpu` 累计计数。占用率要两次采样做差
/// ([`cpu_pct`]),差分放在本地做 —— 在命令里 `sleep 1` 读两次的话,每次
/// exec 都多占 1 秒 channel,高延迟链路上更久。
pub fn sample_command() -> Vec<u8> {
    b"LC_ALL=C; export LC_ALL; \
awk '/^cpu /{print \"cpu\",$2,$3,$4,$5,$6,$7,$8,$9; exit}' /proc/stat 2>/dev/null; \
awk '/^MemTotal:/{t=$2} /^MemAvailable:/{a=$2} END{if(t>0&&a!=\"\")print \"mem\",t,a}' /proc/meminfo 2>/dev/null; \
df -Pk / 2>/dev/null | awk 'NR==2{print \"disk\",$3,$4}'"
        .to_vec()
}

/// 出口国家。curl 优先、没有就 wget、都没有退出 127。
/// `-f`:HTTP 错误(限流 429)给非零退出码,不把错误页当国家码。
///
/// F302:先在**交互** bash(`bash -ic`)里跑,取「用户自己在终端里跑」的那个
/// 结果。exec 起的是非交互 shell,而代理变量常写在 `.bashrc` 非交互
/// `return` 之后 —— 直接跑的话 curl 不走代理,报的是节点本机出口(实报:
/// 标题条 `CN`、用户 bash 里 `JP`)。不用 `-l`:登录 shell 只读 profile 系,
/// `.bash_profile` 没转发 `.bashrc` 时照样漏。
/// - 只取 stdout 最后一个非空行、且必须是两位大写字母:`.bashrc` 里的
///   `echo` 会混进 stdout。
/// - 交互路径拿不到合法国家码(没 bash、`.bashrc` 里 `exec tmux` 把 shell
///   换掉、代理不通)时退回非交互直跑,退出码语义不变。
/// - `unset HISTFILE`:不往用户的 `~/.bash_history` 里写东西。
pub fn country_command() -> Vec<u8> {
    b"q='if command -v curl >/dev/null 2>&1; then curl -fsS --max-time 5 https://ipinfo.io/country; \
elif command -v wget >/dev/null 2>&1; then wget -qO- -T 5 https://ipinfo.io/country; \
else exit 127; fi'; \
if command -v bash >/dev/null 2>&1; then \
c=$(bash -ic \"unset HISTFILE; $q\" </dev/null 2>/dev/null | awk 'NF{l=$0} END{print l}'); \
case $c in [A-Z][A-Z]) printf '%s' \"$c\"; exit 0;; esac; \
fi; \
eval \"$q\""
        .to_vec()
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Reading<T> {
    /// 还没取到过。不显示(连上头几秒不闪一个 `--`)。
    #[default]
    Unknown,
    Ok(T),
    /// 取失败,字符串是给 hover 的原因。显示 `--`。
    Failed(String),
    /// 这台机器上没有这一项(非 Linux 没有内存)。不显示。
    Absent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub used_kb: u64,
    pub total_kb: u64,
}

impl Usage {
    pub fn pct(&self) -> u8 {
        if self.total_kb == 0 {
            return 0;
        }
        ((self.used_kb as f64 * 100.0 / self.total_kb as f64).round() as u64).min(100) as u8
    }
}

/// F307:`/proc/stat` 首行 `cpu` 的累计计数(jiffies),只留做差要的两个量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTimes {
    /// idle + iowait。iowait 是 CPU 在等盘,不是在算。
    pub idle: u64,
    /// user..steal 八项之和。guest 已含在 user 里,不重复加。
    pub total: u64,
}

/// 两次累计计数之间的整机占用率(全部核合计,0~100)。计数没动或倒退
/// (远端重启)时给不出数。
pub fn cpu_pct(prev: CpuTimes, now: CpuTimes) -> Option<u8> {
    let dt = now.total.checked_sub(prev.total)?;
    let di = now.idle.checked_sub(prev.idle)?;
    if dt == 0 {
        return None;
    }
    let busy = dt.saturating_sub(di);
    Some(((busy as f64 * 100.0 / dt as f64).round() as u64).min(100) as u8)
}

/// 从 [`sample_command`] 的输出里取 `cpu` 行。没有这行(非 Linux)= Absent。
pub fn parse_cpu(stdout: &str) -> Reading<CpuTimes> {
    let Some(line) = stdout.lines().find(|l| l.starts_with("cpu ")) else {
        return Reading::Absent;
    };
    let f: Vec<Option<u64>> = line
        .split_whitespace()
        .skip(1)
        .map(|s| s.parse::<u64>().ok())
        .collect();
    // 前四项(user nice system idle)必须有;老内核没有的后几项按 0 算。
    if f.len() < 4 || f.iter().any(Option::is_none) {
        return Reading::Failed(format!("看不懂 /proc/stat:{line}"));
    }
    let f: Vec<u64> = f.into_iter().flatten().collect();
    let at = |i: usize| f.get(i).copied().unwrap_or(0);
    Reading::Ok(CpuTimes {
        idle: at(3) + at(4),
        total: f.iter().take(8).sum(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    /// F307:占用率(%)。首个样本只当基准,`Unknown` 不出格。
    pub cpu: Reading<u8>,
    pub mem: Reading<Usage>,
    pub disk: Reading<Usage>,
    pub country: Reading<String>,
}

/// 解析 [`sample_command`] 的输出。
pub fn parse_sample(stdout: &str) -> (Reading<Usage>, Reading<Usage>) {
    let mut mem = Reading::Absent;
    let mut disk = Reading::Failed("df 没有输出".into());
    for line in stdout.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let n = |i: usize| f.get(i).and_then(|s| s.parse::<u64>().ok());
        match f.first().copied() {
            Some("mem") => {
                mem = match (n(1), n(2)) {
                    (Some(t), Some(a)) if t > 0 => Reading::Ok(Usage {
                        used_kb: t.saturating_sub(a),
                        total_kb: t,
                    }),
                    _ => Reading::Failed(format!("看不懂 /proc/meminfo:{line}")),
                };
            }
            Some("disk") => {
                disk = match (n(1), n(2)) {
                    // df 的 Use% 口径 = used / (used + avail),不是 used / total
                    // (ext4 的保留块会让后者偏低)。与用户在远端敲 df 看到的一致。
                    (Some(u), Some(a)) if u + a > 0 => Reading::Ok(Usage {
                        used_kb: u,
                        total_kb: u + a,
                    }),
                    _ => Reading::Failed(format!("看不懂 df 输出:{line}")),
                };
            }
            _ => {}
        }
    }
    (mem, disk)
}

/// 解析国家命令的结果。`exit` = 远端退出码(`None` = 远端没报)。
pub fn parse_country(exit: Option<u32>, stdout: &str) -> Reading<String> {
    match exit {
        Some(0) | None => {
            let s = stdout.trim();
            if s.len() == 2 && s.bytes().all(|b| b.is_ascii_uppercase()) {
                Reading::Ok(s.to_owned())
            } else {
                Reading::Failed(format!(
                    "ipinfo 返回的不是国家代码:{}",
                    s.chars().take(40).collect::<String>()
                ))
            }
        }
        Some(127) => Reading::Failed("远端没有 curl 也没有 wget".into()),
        Some(28) | Some(4) => Reading::Failed("访问 ipinfo.io 超时 / 网络不通".into()),
        Some(22) | Some(8) => Reading::Failed("ipinfo.io 返回错误(可能被限流)".into()),
        Some(c) => Reading::Failed(format!("取国家失败,退出码 {c}")),
    }
}

/// 到点没有。`busy` 时恒不到(上一次还挂在网络上)。
pub fn due(last: Option<Instant>, busy: bool, every: Duration, now: Instant) -> bool {
    !busy && last.is_none_or(|at| now.duration_since(at) >= every)
}

/// 下一次该醒的时刻(并入 `next_timer_wake`)。`busy` 时 `None` —— 结果回来的
/// 事件会唤醒,在这里报一个过去的时刻会让事件循环忙转(T7)。
pub fn next_due(
    last: Option<Instant>,
    busy: bool,
    every: Duration,
    now: Instant,
) -> Option<Instant> {
    if busy {
        return None;
    }
    Some(last.map_or(now, |at| at + every))
}

#[derive(Debug, Default)]
struct Inner {
    snap: Snapshot,
    sample_at: Option<Instant>,
    sample_busy: bool,
    country_at: Option<Instant>,
    country_busy: bool,
    /// F307:上一次采样的 CPU 累计计数,下一次拿它做差。`reset_schedule`
    /// 清掉 —— 重连后的第一个样本不许跟断线前的计数做差。
    cpu_base: Option<CpuTimes>,
    /// F382:用户点国家格的时刻。结果回来(Ok/Failed 都算)、`reset_schedule`
    /// 清;在这期间国家格转圈。5 分钟一次的自动刷新不置它 —— 不转。
    country_manual_since: Option<Instant>,
    /// F298 复核:`reset_schedule` 每次都递增。换连接(重连/换节点)之后,
    /// 挂在旧连接上、迟迟才回来的探针带的是**旧世代号**——`finish_sample`/
    /// `finish_country` 拿它跟当前世代比,对不上就整条丢弃(不写快照、不清
    /// busy),不然旧连接的结果会盖掉新连接刚置上的 busy 或者写进一份过期
    /// 数据。
    generation: u64,
}

/// 一条连接的状态格子。`Clone` = 同一份(`Arc`)。
#[derive(Debug, Clone, Default)]
pub struct StatsCell(Arc<Mutex<Inner>>);

/// 事件循环这一侧要发起什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Plan {
    pub sample: bool,
    pub country: bool,
    /// 发起这一轮时的世代号。task 把它原样带回 `finish_sample`/
    /// `finish_country`,用来分辨「这条结果是不是已经作废的上一轮」。
    pub generation: u64,
}

impl StatsCell {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // 中毒 = 某个 task 在持锁时 panic;数据只是显示用,照读。
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn snapshot(&self) -> Snapshot {
        self.lock().snap.clone()
    }
    /// 判到点并**同一次加锁里**置 busy、记发起时刻(发起侧只有事件循环一个线程,
    /// 同 `BootstrapFlags` 的前提)。
    pub fn plan(&self, now: Instant) -> Plan {
        let mut g = self.lock();
        let p = Plan {
            sample: due(g.sample_at, g.sample_busy, SAMPLE_EVERY, now),
            country: due(g.country_at, g.country_busy, COUNTRY_EVERY, now),
            generation: g.generation,
        };
        if p.sample {
            g.sample_busy = true;
            g.sample_at = Some(now);
        }
        if p.country {
            g.country_busy = true;
            g.country_at = Some(now);
        }
        p
    }
    pub fn next_wake(&self, now: Instant) -> Option<Instant> {
        let g = self.lock();
        [
            next_due(g.sample_at, g.sample_busy, SAMPLE_EVERY, now),
            next_due(g.country_at, g.country_busy, COUNTRY_EVERY, now),
        ]
        .into_iter()
        .flatten()
        .min()
    }
    /// `generation` 必须是发起这次采样时 [`Plan::generation`] 给的那个值。
    /// 对不上当前世代(其间 `reset_schedule` 被调过)就整条丢弃——**既不
    /// 写快照,也不清 busy**:busy 是新世代自己置的,旧世代的结果没资格
    /// 清它,清了会让新一轮误以为「已经有结果回来了」而提前放行下一次 due。
    pub fn finish_sample(&self, generation: u64, mem: Reading<Usage>, disk: Reading<Usage>) {
        let mut g = self.lock();
        if generation != g.generation {
            return;
        }
        g.snap.mem = mem;
        g.snap.disk = disk;
        g.sample_busy = false;
    }
    /// F307:这一轮采样里的 CPU 计数。世代校验同 [`Self::finish_sample`],
    /// 旧世代的样本也不许当基准。**不碰 busy** —— 那归 `finish_sample`。
    ///
    /// 有基准就做差出数;没有(首样本 / 刚重置 / 刚失败过)只记基准、显示
    /// 不动。失败与 Absent 都清基准:跨过失败间隔做差得出的不是「最近一个
    /// 周期」的平均。
    pub fn finish_cpu(&self, generation: u64, r: Reading<CpuTimes>) {
        let mut g = self.lock();
        if generation != g.generation {
            return;
        }
        match r {
            Reading::Ok(now) => {
                if let Some(p) = g.cpu_base.and_then(|b| cpu_pct(b, now)) {
                    g.snap.cpu = Reading::Ok(p);
                }
                g.cpu_base = Some(now);
            }
            Reading::Failed(why) => {
                g.snap.cpu = Reading::Failed(why);
                g.cpu_base = None;
            }
            Reading::Absent => {
                g.snap.cpu = Reading::Absent;
                g.cpu_base = None;
            }
            Reading::Unknown => {}
        }
    }
    /// 同 [`Self::finish_sample`] 的世代校验。
    pub fn finish_country(&self, generation: u64, c: Reading<String>) {
        let mut g = self.lock();
        if generation != g.generation {
            return;
        }
        g.snap.country = c;
        g.country_busy = false;
        g.country_manual_since = None;
    }
    /// 用户点了国家那格:下一次 tick 立刻取(在途时不叠发),并开始转圈(F382)。
    pub fn refresh_country_now(&self, now: Instant) {
        let mut g = self.lock();
        g.country_at = None;
        g.country_manual_since = Some(now);
    }
    /// F382:国家格此刻该不该转圈。硬上限 [`SPIN_CAP`] —— 标志万一漏清,
    /// 也不许永远转下去(转圈期间每 100ms 一帧,永远转 = 永远不空闲)。
    pub fn country_spinning(&self, now: Instant) -> bool {
        self.lock()
            .country_manual_since
            .is_some_and(|at| now.saturating_duration_since(at) < SPIN_CAP)
    }
    /// 断线重连换了 handle:两项都立刻重取,旧值留着(不闪空)。世代号
    /// 递增——挂在旧连接上还在途的探针,回来时会因为世代对不上被丢弃。
    pub fn reset_schedule(&self) {
        let mut g = self.lock();
        g.sample_at = None;
        g.country_at = None;
        g.sample_busy = false;
        g.country_busy = false;
        g.cpu_base = None;
        g.country_manual_since = None;
        g.generation = g.generation.wrapping_add(1);
    }
}

/// 标题条上的一格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    pub hover: String,
    pub warn: bool,
    /// 点它刷新国家。
    pub is_country: bool,
    /// F382:国家格正在等手动刷新的结果 —— 画转圈不画字。`pieces` 恒给
    /// `false`,由调用方按 [`StatsCell::country_spinning`] 用 [`with_spinner`] 置。
    pub spinning: bool,
}

/// F382:把「正在手动刷新」盖到国家格上。没有国家格(还没取到过)时不动。
pub fn with_spinner(mut ps: Vec<Piece>, spinning: bool) -> Vec<Piece> {
    for p in ps.iter_mut().filter(|p| p.is_country) {
        p.spinning = spinning;
        if spinning {
            p.hover = "正在查询出口国家…".into();
        }
    }
    ps
}

fn gib(kb: u64) -> String {
    format!("{:.1} GiB", kb as f64 / 1024.0 / 1024.0)
}

/// 快照 → 标题条上的几格(从左到右:CPU、内存、磁盘、国家)。`Unknown`/`Absent` 不出格。
pub fn pieces(s: &Snapshot) -> Vec<Piece> {
    let mut out = Vec::new();
    match &s.cpu {
        Reading::Ok(p) => out.push(Piece {
            text: format!("CPU {p}%"),
            hover: "CPU 占用(最近一个采样周期的平均,全部核合计)".into(),
            warn: *p >= WARN_PCT,
            is_country: false,
            spinning: false,
        }),
        Reading::Failed(why) => out.push(Piece {
            text: "CPU --".into(),
            hover: why.clone(),
            warn: false,
            is_country: false,
            spinning: false,
        }),
        Reading::Unknown | Reading::Absent => {}
    }
    let usage = |label: &str, r: &Reading<Usage>, out: &mut Vec<Piece>| match r {
        Reading::Ok(u) => out.push(Piece {
            text: format!("{label} {}%", u.pct()),
            hover: format!("{label}已用 {} / {}", gib(u.used_kb), gib(u.total_kb)),
            warn: u.pct() >= WARN_PCT,
            is_country: false,
            spinning: false,
        }),
        Reading::Failed(why) => out.push(Piece {
            text: format!("{label} --"),
            hover: why.clone(),
            warn: false,
            is_country: false,
            spinning: false,
        }),
        Reading::Unknown | Reading::Absent => {}
    };
    usage("内存", &s.mem, &mut out);
    usage("磁盘", &s.disk, &mut out);
    match &s.country {
        Reading::Ok(c) => out.push(Piece {
            text: c.clone(),
            hover: "远端出口国家(ipinfo.io),点击刷新".into(),
            warn: false,
            is_country: true,
            spinning: false,
        }),
        Reading::Failed(why) => out.push(Piece {
            text: "--".into(),
            hover: format!("{why}\n点击重试"),
            warn: false,
            is_country: true,
            spinning: false,
        }),
        Reading::Unknown | Reading::Absent => {}
    }
    out
}

/// 窄条上一段内容的显示档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Full,
    Short,
    Hidden,
}

/// 标题条各段在「完整 / 缩写」两种形态下的占宽(px,已含各自的内边距)。
/// 没有的段两个宽度都填 0。
#[derive(Debug, Clone, Copy)]
pub struct Widths {
    pub ports_full: f32,
    pub ports_short: f32,
    pub stats_full: f32,
    pub stats_short: f32,
    pub title_full: f32,
    pub title_short: f32,
}

/// 窄条降级方案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarPlan {
    pub ports: Form,
    pub stats: Form,
    /// 标题用缩短形态(去掉序号与目录名)。
    pub title_short: bool,
}

/// 极窄时标题保底宽度(pt):状态段缩写还留着,标题给省略号截断也要留这么多。
pub const SHORT_TITLE_RESERVE: f32 = 64.0;

/// 窄条取舍(用户确认的顺序),`avail` 是按钮组之外剩下的宽度:
/// 1. 全部完整;2. 状态段与端口缩写;3. 再把标题缩短(去序号和目录名);
/// 4. 端口先让位;5. 状态缩写仍留着,标题(缩短形态)宁可被省略号截断也只保底
///    [`SHORT_TITLE_RESERVE`];6. 状态段也让位,标题独占(整标题放不下就用缩短形态)。
///
/// 前四档都要求**整个标题放得下**。第 5 档是 v0.1.163 补的:实机 DPI 2.0 的窄条上
/// 1~4 档都放不下,状态段整段消失,用户反馈「CPU、国家都没了」——状态信息比标题
/// 尾巴更值得留(完整标题在悬停里)。
pub fn bar_plan(avail: f32, w: &Widths) -> BarPlan {
    let tiers = [
        (Form::Full, Form::Full, false),
        (Form::Short, Form::Short, false),
        (Form::Short, Form::Short, true),
        (Form::Hidden, Form::Short, true),
    ];
    for (ports, stats, title_short) in tiers {
        let used = match ports {
            Form::Full => w.ports_full,
            Form::Short => w.ports_short,
            Form::Hidden => 0.0,
        } + match stats {
            Form::Full => w.stats_full,
            _ => w.stats_short,
        } + if title_short {
            w.title_short
        } else {
            w.title_full
        };
        if used <= avail {
            return BarPlan {
                ports,
                stats,
                title_short,
            };
        }
    }
    if w.stats_short > 0.0 && avail - w.stats_short >= w.title_short.min(SHORT_TITLE_RESERVE) {
        return BarPlan {
            ports: Form::Hidden,
            stats: Form::Short,
            title_short: true,
        };
    }
    BarPlan {
        ports: Form::Hidden,
        stats: Form::Hidden,
        title_short: w.title_full > avail,
    }
}

/// 状态格的缩写:`CPU 9%` → `C 9%`、`内存 39%` → `M 39%`、`磁盘 59%` → `D 59%`。
/// 国家格(`JP`)等不认识前缀的原样返回。
pub fn short_text(text: &str) -> String {
    for (long, short) in [("CPU ", "C "), ("内存 ", "M "), ("磁盘 ", "D ")] {
        if let Some(rest) = text.strip_prefix(long) {
            return format!("{short}{rest}");
        }
    }
    text.to_string()
}

/// 端口格的缩写:`CDP:9222 +1` → `CDP +1`(去掉端口号,保留「还有 N 个」)。
pub fn short_ports(text: &str) -> String {
    let mut it = text.split_whitespace();
    let head = it.next().unwrap_or("");
    let head = head.split(':').next().unwrap_or(head);
    std::iter::once(head)
        .chain(it)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 自证会变红:把 disk 的 total 改成只取 `$2`(总量)口径。
    #[test]
    fn a_linux_sample_parses_into_memory_and_df_style_disk_usage() {
        let (m, d) = parse_sample("mem 8000000 2000000\ndisk 710 290\n");
        assert_eq!(
            m,
            Reading::Ok(Usage {
                used_kb: 6000000,
                total_kb: 8000000
            })
        );
        assert_eq!(
            d,
            Reading::Ok(Usage {
                used_kb: 710,
                total_kb: 1000
            })
        );
        assert_eq!(
            match d {
                Reading::Ok(u) => u.pct(),
                _ => 0,
            },
            71
        );
    }

    /// 非 Linux:没有 mem 行 → 内存 Absent(不出格),磁盘照常。
    /// 自证会变红:把 `mem` 初值改成 `Reading::Failed(..)`。
    #[test]
    fn no_meminfo_means_memory_is_absent_not_failed() {
        let (m, d) = parse_sample("disk 1 1\n");
        assert_eq!(m, Reading::Absent);
        assert!(matches!(d, Reading::Ok(_)));
        assert!(pieces(&Snapshot {
            cpu: Reading::Unknown,
            mem: m,
            disk: d,
            country: Reading::Unknown
        })
        .iter()
        .all(|p| !p.text.starts_with("内存")));
    }

    #[test]
    fn garbage_is_a_failure_with_a_reason() {
        let (m, d) = parse_sample("mem x y\n");
        assert!(matches!(m, Reading::Failed(_)));
        assert!(matches!(d, Reading::Failed(_)));
    }

    /// 自证会变红:删掉 127 分支(落到通用「退出码」文案)。
    #[test]
    fn country_exit_codes_map_to_reasons_a_user_can_act_on() {
        assert_eq!(parse_country(Some(0), "JP\n"), Reading::Ok("JP".into()));
        assert!(matches!(
            parse_country(Some(0), "<html>"),
            Reading::Failed(_)
        ));
        match parse_country(Some(127), "") {
            Reading::Failed(s) => assert!(s.contains("curl"), "{s}"),
            _ => panic!(),
        }
        match parse_country(Some(22), "") {
            Reading::Failed(s) => assert!(s.contains("限流"), "{s}"),
            _ => panic!(),
        }
    }

    /// busy 时不到点、也不报唤醒时刻(报过去的时刻 = T7 忙转)。
    /// 自证会变红:把 `next_due` 里 `if busy { return None; }` 删掉。
    #[test]
    fn a_busy_probe_is_never_due_and_never_asks_for_a_wakeup() {
        let now = Instant::now();
        assert!(!due(None, true, SAMPLE_EVERY, now));
        assert_eq!(next_due(None, true, SAMPLE_EVERY, now), None);
        assert!(due(None, false, SAMPLE_EVERY, now));
        let last = now - Duration::from_secs(3);
        assert!(!due(Some(last), false, SAMPLE_EVERY, now));
        assert_eq!(
            next_due(Some(last), false, SAMPLE_EVERY, now),
            Some(last + SAMPLE_EVERY)
        );
    }

    /// plan 同时置 busy:连续两次 plan,第二次不会再发。
    /// 自证会变红:删掉 `plan` 里 `g.sample_busy = true;`。
    ///
    /// 注意:仅靠「同一个 `now` 连打两次 plan」抓不住这处删除 —— `sample_at`
    /// 已经写成 `Some(now)`,`due()` 光靠这一条就会判「未到点」,busy 与否不
    /// 影响结果。真正需要 busy 的场景是「探针还没回来、但已经过了一个采样
    /// 周期」,所以下面额外把时钟拨过 `SAMPLE_EVERY`、且**不**调用
    /// `finish_sample`(探针仍在途)再 plan 一次。
    #[test]
    fn planning_marks_busy_so_a_second_tick_does_not_double_fire() {
        let c = StatsCell::default();
        let now = Instant::now();
        assert_eq!(
            c.plan(now),
            Plan {
                sample: true,
                country: true,
                generation: 0,
            }
        );
        assert_eq!(c.plan(now), Plan::default());
        // 探针仍未返回(没调 finish_sample),但时钟已经过了一个采样周期:
        // 没有 busy 挡着的话,due() 会因为 sample_at 过期而重新判定到点。
        let still_busy_but_overdue = now + SAMPLE_EVERY + Duration::from_secs(1);
        assert!(
            !c.plan(still_busy_but_overdue).sample,
            "上一次探针还没回来,不该在它还在途时重发"
        );
        c.finish_sample(0, Reading::Absent, Reading::Absent);
        assert!(!c.plan(now).sample, "刚采过,10 秒内不该再采");
        c.refresh_country_now(now);
        c.finish_country(0, Reading::Unknown);
        assert!(c.plan(now).country, "点了刷新,下一次 tick 该立刻取");
    }

    /// F298 复核(Important):`reset_schedule`(换连接/换节点)之后,挂在
    /// 旧连接上迟迟才回来的采样结果,既不能覆盖快照,也不能清掉新一轮的
    /// busy——不然旧连接的过期数据会显示成「当前」,或者让新一轮误以为
    /// 已经有结果回来而提前放行下一次 due。
    ///
    /// 自证会变红:把 `finish_sample` 里的世代校验删掉(`if generation !=
    /// g.generation { return; }`)。
    #[test]
    fn a_late_result_from_before_a_reset_neither_overwrites_the_snapshot_nor_clears_the_new_busy() {
        let c = StatsCell::default();
        let now = Instant::now();

        // 第一轮:发起采样,拿到世代号(此时是 0),但探针还没回来。
        let old_gen = c.plan(now).generation;

        // 换连接:调度重置,世代号往前走一格;新一轮立刻发起(sample_at
        // 被清空、busy 也被清空,due() 会重新判定到点),busy 再次置起。
        c.reset_schedule();
        let new_gen = c.plan(now).generation;
        assert_ne!(old_gen, new_gen, "reset_schedule 必须递增世代号");

        // 旧世代的探针这时候才姗姗来迟。
        c.finish_sample(
            old_gen,
            Reading::Ok(Usage {
                used_kb: 999,
                total_kb: 1000,
            }),
            Reading::Ok(Usage {
                used_kb: 999,
                total_kb: 1000,
            }),
        );

        // 快照没被这份过期数据污染——还是初始的 Unknown。
        assert_eq!(
            c.snapshot().mem,
            Reading::Unknown,
            "旧世代的结果不该写进快照"
        );
        assert_eq!(
            c.snapshot().disk,
            Reading::Unknown,
            "旧世代的结果不该写进快照"
        );
        // busy 也没被清掉——新一轮的探针还在途,due() 该继续判「未到点」。
        assert!(
            !c.plan(now).sample,
            "旧世代的结果不该清掉新一轮的 busy,不然会误判成已经有结果回来了"
        );

        // 对照:带上正确的当前世代号,结果才应该生效。
        c.finish_sample(
            new_gen,
            Reading::Ok(Usage {
                used_kb: 1,
                total_kb: 1000,
            }),
            Reading::Ok(Usage {
                used_kb: 1,
                total_kb: 1000,
            }),
        );
        assert_eq!(
            c.snapshot().mem,
            Reading::Ok(Usage {
                used_kb: 1,
                total_kb: 1000
            })
        );
    }

    /// 同上,`finish_country` 那一路。
    #[test]
    fn a_late_country_result_from_before_a_reset_is_dropped_too() {
        let c = StatsCell::default();
        let now = Instant::now();
        let old_gen = c.plan(now).generation;
        c.reset_schedule();
        let new_gen = c.plan(now).generation;

        c.finish_country(old_gen, Reading::Ok("JP".into()));
        assert_eq!(
            c.snapshot().country,
            Reading::Unknown,
            "旧世代的国家结果不该写进快照"
        );
        assert!(!c.plan(now).country, "旧世代的结果不该清掉新一轮的 busy");

        c.finish_country(new_gen, Reading::Ok("JP".into()));
        assert_eq!(c.snapshot().country, Reading::Ok("JP".into()));
    }

    /// ≥90% 标 warn,89% 不标。自证会变红:`>=` 改 `>`(90% 不标)。
    #[test]
    fn ninety_percent_is_a_warning() {
        let at = |used| Snapshot {
            mem: Reading::Ok(Usage {
                used_kb: used,
                total_kb: 100,
            }),
            ..Default::default()
        };
        assert!(pieces(&at(90))[0].warn);
        assert!(!pieces(&at(89))[0].warn);
    }

    #[test]
    fn failures_render_as_dashes_with_the_reason_on_hover() {
        let s = Snapshot {
            disk: Reading::Failed("df 没有输出".into()),
            country: Reading::Failed("远端没有 curl 也没有 wget".into()),
            ..Default::default()
        };
        let p = pieces(&s);
        assert_eq!(p[0].text, "磁盘 --");
        assert_eq!(p[0].hover, "df 没有输出");
        assert_eq!(p[1].text, "--");
        assert!(p[1].is_country);
    }

    fn widths() -> Widths {
        Widths {
            ports_full: 80.0,
            ports_short: 40.0,
            stats_full: 200.0,
            stats_short: 120.0,
            title_full: 300.0,
            title_short: 150.0,
        }
    }

    /// 五档依次降级:每个临界点各给「恰好」与「差一点」。
    /// 自证会变红:把 `used <= avail` 改成 `<`,调换 tiers 顺序,或删掉第 5 档。
    #[test]
    fn the_title_bar_degrades_in_the_agreed_order() {
        let w = widths();
        let p = |a| bar_plan(a, &w);
        assert_eq!(
            p(580.0),
            BarPlan {
                ports: Form::Full,
                stats: Form::Full,
                title_short: false
            }
        );
        assert_eq!(
            p(579.0),
            BarPlan {
                ports: Form::Short,
                stats: Form::Short,
                title_short: false
            }
        );
        assert_eq!(
            p(460.0),
            BarPlan {
                ports: Form::Short,
                stats: Form::Short,
                title_short: false
            }
        );
        assert_eq!(
            p(459.0),
            BarPlan {
                ports: Form::Short,
                stats: Form::Short,
                title_short: true
            }
        );
        assert_eq!(
            p(310.0),
            BarPlan {
                ports: Form::Short,
                stats: Form::Short,
                title_short: true
            }
        );
        assert_eq!(
            p(309.0),
            BarPlan {
                ports: Form::Hidden,
                stats: Form::Short,
                title_short: true
            }
        );
        assert_eq!(
            p(270.0),
            BarPlan {
                ports: Form::Hidden,
                stats: Form::Short,
                title_short: true
            }
        );
        // 第 5 档:状态缩写还留着,标题只保底 SHORT_TITLE_RESERVE(64)。
        assert_eq!(
            p(269.0),
            BarPlan {
                ports: Form::Hidden,
                stats: Form::Short,
                title_short: true
            }
        );
        assert_eq!(
            p(184.0),
            BarPlan {
                ports: Form::Hidden,
                stats: Form::Short,
                title_short: true
            }
        );
        // 再窄状态段才让位;标题放不下完整形态就用缩短形态。
        assert_eq!(
            p(183.0),
            BarPlan {
                ports: Form::Hidden,
                stats: Form::Hidden,
                title_short: true
            }
        );
        let no_stats = Widths {
            stats_short: 0.0,
            stats_full: 0.0,
            ..w
        };
        assert_eq!(
            bar_plan(100.0, &no_stats),
            BarPlan {
                ports: Form::Hidden,
                stats: Form::Hidden,
                title_short: true
            },
            "没有状态段时不走第 5 档"
        );
    }

    /// 缩写:状态格取首字母,端口去掉端口号但保留「+N」,国家格不动。
    #[test]
    fn short_forms_keep_the_numbers_and_drop_the_words() {
        assert_eq!(short_text("CPU 9%"), "C 9%");
        assert_eq!(short_text("内存 39%"), "M 39%");
        assert_eq!(short_text("磁盘 59%"), "D 59%");
        assert_eq!(short_text("JP"), "JP");
        assert_eq!(short_text("内存 --"), "M --");
        assert_eq!(short_ports("CDP:9222"), "CDP");
        assert_eq!(short_ports("CDP:9222 +1"), "CDP +1");
    }

    /// 在本机 `sh` 里真跑一遍 `country_command()`:假 HOME 放一份 `.bashrc`,
    /// 假 `curl` 按有没有 `https_proxy` 回答 `JP` / `CN` —— 复刻 v0.1.119 实报
    /// 「标题条 CN、自己 bash 里 JP」(代理写在 `.bashrc` 非交互 `return` 之后)。
    #[cfg(unix)]
    fn run_country(bashrc: &str) -> (Option<i32>, String) {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let curl = bin.join("curl");
        std::fs::write(
            &curl,
            "#!/bin/sh\nif [ -n \"$https_proxy\" ]; then printf JP; else printf CN; fi\n",
        )
        .unwrap();
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(home.path().join(".bashrc"), bashrc).unwrap();
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(String::from_utf8(country_command()).unwrap())
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", path)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    }

    /// F302:代理写在 `.bashrc` 的非交互 `return` 之后,取到的是**走代理**的
    /// 国家 —— 与用户在自己 bash 里跑的一致。
    ///
    /// 自证会变红:把 `country_command` 改回直接跑 curl(不经 `bash -ic`)。
    #[cfg(unix)]
    #[test]
    fn the_country_sees_the_proxy_exported_after_the_non_interactive_return_in_bashrc() {
        let (code, out) = run_country(
            "case $- in *i*) ;; *) return;; esac\n\
             echo 欢迎回来\n\
             export https_proxy=http://127.0.0.1:7890\n",
        );
        assert_eq!(code, Some(0));
        assert_eq!(
            parse_country(Some(0), &out),
            Reading::Ok("JP".into()),
            "stdout={out:?}"
        );
    }

    /// F302:`.bashrc` 里 `exec tmux` 一类把交互 shell 整个换掉(没 tty 时
    /// tmux 立刻报错退出),curl 根本没跑 —— 必须退回非交互再取一次,而不是
    /// 每 5 分钟都 `--`。
    ///
    /// 自证会变红:删掉命令里交互路径失败后的回退那一段。
    #[cfg(unix)]
    #[test]
    fn a_bashrc_that_replaces_the_shell_falls_back_to_the_plain_command() {
        let (code, out) = run_country("exec false\n");
        assert_eq!(code, Some(0));
        assert_eq!(
            parse_country(Some(0), &out),
            Reading::Ok("CN".into()),
            "stdout={out:?}"
        );
    }

    // ---- F307:CPU ----

    fn cpu(idle: u64, total: u64) -> CpuTimes {
        CpuTimes { idle, total }
    }

    /// `/proc/stat` 首行:user nice system idle iowait irq softirq steal。
    /// iowait 算空闲(CPU 在等盘,不是在算);guest 已含在 user 里,不重复加。
    /// 自证会变红:把 iowait 从 idle 里拿掉。
    #[test]
    fn the_cpu_line_counts_iowait_as_idle() {
        let out = "cpu 10 20 30 400 40 5 5 0 7 0\nmem 8 4\ndisk 1 1\n";
        assert_eq!(parse_cpu(out), Reading::Ok(cpu(440, 510)));
    }

    /// 没有 `/proc/stat`(非 Linux)→ Absent,不出格;有行但看不懂 → Failed。
    /// 自证会变红:把缺行时的返回改成 `Failed`。
    #[test]
    fn no_proc_stat_means_cpu_is_absent_and_garbage_is_a_failure() {
        assert_eq!(parse_cpu("disk 1 1\n"), Reading::Absent);
        assert!(matches!(parse_cpu("cpu x y z w\n"), Reading::Failed(_)));
    }

    /// 占用率 = 1 − Δidle/Δtotal。计数没动 / 倒退(远端重启)给不出数。
    /// 自证会变红:两处 `checked_sub` 都换成 `wrapping_sub`(倒退那条给出荒唐值)。
    #[test]
    fn usage_is_the_busy_share_of_the_interval_and_a_stalled_or_rewound_counter_gives_none() {
        assert_eq!(cpu_pct(cpu(100, 200), cpu(170, 300)), Some(30));
        assert_eq!(cpu_pct(cpu(100, 200), cpu(100, 300)), Some(100));
        assert_eq!(cpu_pct(cpu(100, 200), cpu(100, 200)), None);
        assert_eq!(cpu_pct(cpu(100, 200), cpu(10, 20)), None);
    }

    /// 首个样本没有基准 → 不出格(不闪 `--`);第二个样本起才有数。
    /// 自证会变红:首样本时把 `snap.cpu` 写成 `Ok(0)`。
    #[test]
    fn the_first_sample_shows_no_cpu_and_the_second_one_does() {
        let c = StatsCell::default();
        let g = c.plan(Instant::now()).generation;
        c.finish_cpu(g, Reading::Ok(cpu(100, 200)));
        assert_eq!(c.snapshot().cpu, Reading::Unknown);
        assert!(pieces(&c.snapshot())
            .iter()
            .all(|p| !p.text.starts_with("CPU")));
        c.finish_cpu(g, Reading::Ok(cpu(170, 300)));
        assert_eq!(c.snapshot().cpu, Reading::Ok(30));
    }

    /// 换连接(`reset_schedule`)之后基准作废:重连回来的第一个样本不能跟
    /// 断线前那台机器的计数做差,旧数留着(不闪空),再下一个样本才更新。
    /// 自证会变红:删掉 `reset_schedule` 里清基准那一句。
    #[test]
    fn a_reset_drops_the_cpu_baseline_so_two_machines_are_never_diffed() {
        let c = StatsCell::default();
        let g = c.plan(Instant::now()).generation;
        c.finish_cpu(g, Reading::Ok(cpu(100, 200)));
        c.finish_cpu(g, Reading::Ok(cpu(170, 300)));
        c.reset_schedule();
        let g = c.plan(Instant::now()).generation;
        // 另一台机器的计数:与旧基准做差会得出 90%。
        c.finish_cpu(g, Reading::Ok(cpu(180, 400)));
        assert_eq!(c.snapshot().cpu, Reading::Ok(30), "旧数留着,不跟旧基准做差");
        c.finish_cpu(g, Reading::Ok(cpu(270, 500)));
        assert_eq!(c.snapshot().cpu, Reading::Ok(10));
    }

    /// 旧世代的 CPU 结果同 `finish_sample` 一样整条丢弃(也不许当基准)。
    /// 自证会变红:删掉 `finish_cpu` 里的世代校验。
    #[test]
    fn a_late_cpu_result_from_before_a_reset_is_dropped() {
        let c = StatsCell::default();
        let old = c.plan(Instant::now()).generation;
        c.reset_schedule();
        let new = c.plan(Instant::now()).generation;
        c.finish_cpu(old, Reading::Ok(cpu(100, 200)));
        c.finish_cpu(new, Reading::Ok(cpu(170, 300)));
        assert_eq!(
            c.snapshot().cpu,
            Reading::Unknown,
            "旧世代的样本被当成了基准"
        );
    }

    /// 采样失败 → 显示 `CPU --` 且基准作废(失败间隔里的差分不是 10 秒平均)。
    /// 自证会变红:失败时不清基准。
    #[test]
    fn a_failed_sample_shows_dashes_and_restarts_the_baseline() {
        let c = StatsCell::default();
        let g = c.plan(Instant::now()).generation;
        c.finish_cpu(g, Reading::Ok(cpu(100, 200)));
        c.finish_cpu(g, Reading::Failed("采样超时".into()));
        assert_eq!(pieces(&c.snapshot())[0].text, "CPU --");
        c.finish_cpu(g, Reading::Ok(cpu(170, 300)));
        assert!(
            matches!(c.snapshot().cpu, Reading::Failed(_)),
            "失败后首个样本只当基准"
        );
    }

    /// CPU 排在最左,≥90% 标 warn。自证会变红:把 CPU 挪到内存之后。
    #[test]
    fn cpu_leads_the_segment_and_ninety_percent_warns() {
        let s = Snapshot {
            cpu: Reading::Ok(90),
            mem: Reading::Ok(Usage {
                used_kb: 43,
                total_kb: 100,
            }),
            ..Default::default()
        };
        let p = pieces(&s);
        assert_eq!(p[0].text, "CPU 90%");
        assert!(p[0].warn);
        assert_eq!(p[1].text, "内存 43%");
        let s = Snapshot {
            cpu: Reading::Ok(89),
            ..Default::default()
        };
        assert!(!pieces(&s)[0].warn);
    }

    /// 采样命令真的带出 `cpu` 行,且解析得通(本机 `sh`,Linux 才有 /proc/stat)。
    /// 自证会变红:从 `sample_command` 里删掉 /proc/stat 那段。
    #[cfg(target_os = "linux")]
    #[test]
    fn the_sample_command_emits_a_cpu_line_that_parses() {
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(String::from_utf8(sample_command()).unwrap())
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(matches!(parse_cpu(&out), Reading::Ok(_)), "stdout={out:?}");
    }

    /// F382:手动刷新从点击转到结果回来(Ok/Failed 都算);自动刷新不转;
    /// 换连接清掉;漏清也最多转 `SPIN_CAP`。
    ///
    /// 自证会变红:`finish_country` 不清标志(第二段红);`reset_schedule` 不清
    /// (第三段红);`country_spinning` 去掉上限(最后一条红)。
    #[test]
    fn the_country_spins_from_a_manual_click_until_any_result_comes_back() {
        let c = StatsCell::default();
        let now = Instant::now();
        let g = c.plan(now).generation;
        assert!(!c.country_spinning(now), "自动刷新不该转");
        c.finish_country(g, Reading::Ok("JP".into()));

        c.refresh_country_now(now);
        assert!(c.country_spinning(now));
        let g = c.plan(now).generation;
        assert!(c.country_spinning(now), "发出去之后、结果回来之前还在转");
        c.finish_country(g, Reading::Failed("超时".into()));
        assert!(!c.country_spinning(now), "失败也是新结果,该停");

        c.refresh_country_now(now);
        c.reset_schedule();
        assert!(!c.country_spinning(now), "换连接后旧的点击不该接着转");

        c.refresh_country_now(now);
        assert!(!c.country_spinning(now + SPIN_CAP), "到上限还在转");
    }

    /// F382:只有国家格转,别的格不受影响;转时 hover 说在查。
    #[test]
    fn only_the_country_piece_spins() {
        let s = Snapshot {
            cpu: Reading::Unknown,
            mem: Reading::Ok(Usage {
                used_kb: 1,
                total_kb: 2,
            }),
            disk: Reading::Unknown,
            country: Reading::Ok("JP".into()),
        };
        let ps = with_spinner(pieces(&s), true);
        assert!(ps.iter().all(|p| p.spinning == p.is_country));
        assert!(ps
            .iter()
            .any(|p| p.is_country && p.hover.contains("正在查询")));
        assert!(with_spinner(pieces(&s), false).iter().all(|p| !p.spinning));
    }
}
