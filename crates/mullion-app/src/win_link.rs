//! F402:一键开启 Windows 连接的纯判据与状态机。零 IO、零 async、零 UI 类型,可无头单测。
//! 设计:`docs/superpowers/specs/2026-12-08-f402-one-click-windows-link-design.md`。

use std::collections::{BTreeMap, BTreeSet};

use mullion_store::tunnel::{fnv1a64, TunnelId};

/// 节点键:`user@host:port`,host 小写。取 pane 连接的**最终一跳**(跳板链不参与:
/// 直连与经代理到达同一台机器必须是同一个键)。
pub fn node_key(user: &str, host: &str, port: u16) -> String {
    format!(
        "{}@{}:{}",
        user.trim(),
        host.trim().to_ascii_lowercase(),
        port
    )
}

/// F411:节点键的统一入口。**多线路设备锚定到库里第 1 条线路的地址**:同一台机器
/// 经直连或经跳板到达,最终一跳地址不同,却必须是同一个节点,故有 `anchor` 时
/// 取 `node_key(user, anchor)`;单线路与快速连接(无 anchor)按实连地址认,
/// 已有授权与隐藏隧道 id 不变。
///
/// **不用会话 id**:`Vault::add` 取 `max+1`,删掉 id 最大的会话再新建会复用 id,
/// 而 F402 的本机确认只增不删 —— 按 id 认的话,新建的另一台机器会继承旧确认、
/// 跳过风险确认框。地址锚点与 F411 之前的语义一致,不引入新的复用面。
pub fn node_key_for(anchor: Option<(&str, u16)>, user: &str, host: &str, port: u16) -> String {
    match anchor {
        Some((h, p)) => node_key(user, h, p),
        None => node_key(user, host, port),
    }
}

/// 写进 Windows 授权文件的每节点标记后缀:`mullion-win:<8 位十六进制>`。
pub fn node_tag(node_key: &str) -> String {
    format!("{:08x}", fnv1a64(node_key) & 0xffff_ffff)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PubKeyError {
    Empty,
    /// 含控制字符/引号/`$`/反引号 —— 这些会让它在提权命令行里变成注入。
    ForbiddenChar(char),
    NotEd25519,
}

/// 校验节点公钥并规整成 `ssh-ed25519 <base64>`(丢掉注释字段)。
/// 它要进**提权**命令行,所以只收 ed25519、只收 base64 字符集,宁可误拒。
pub fn validate_pubkey(line: &str) -> Result<String, PubKeyError> {
    let line = line.trim();
    if line.is_empty() {
        return Err(PubKeyError::Empty);
    }
    if let Some(c) = line
        .chars()
        .find(|c| c.is_control() || matches!(c, '\'' | '"' | '`' | '$' | ';' | '&' | '|'))
    {
        return Err(PubKeyError::ForbiddenChar(c));
    }
    let mut it = line.split_whitespace();
    let (Some(kind), Some(body)) = (it.next(), it.next()) else {
        return Err(PubKeyError::NotEd25519);
    };
    // ed25519 公钥的 blob 固定 51 字节 → base64 68 字符,且恒以此前缀开头
    let ok = kind == "ssh-ed25519"
        && body.len() == 68
        && body.starts_with("AAAAC3NzaC1lZDI1NTE5AAAA")
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    if !ok {
        return Err(PubKeyError::NotEd25519);
    }
    Ok(format!("{kind} {body}"))
}

/// 开启流程最后一步(节点上跑 `win run 'Write-Output ok'`)的结果分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfCheck {
    Ok,
    /// sshd 还没开始监听:稍后重试。
    NotListening,
    /// 本节点公钥没登记到 Windows:走 `-AuthorizeOnly` 再试一次。
    KeyNotAuthorized,
    HostKeyMismatch,
    Other(String),
}

pub fn classify_selfcheck(exit_code: i32, stdout: &str, stderr: &str) -> SelfCheck {
    if exit_code == 0 && stdout.trim() == "ok" {
        return SelfCheck::Ok;
    }
    if stderr.contains("Permission denied (publickey") {
        return SelfCheck::KeyNotAuthorized;
    }
    if stderr.contains("Host key verification failed")
        || stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
    {
        return SelfCheck::HostKeyMismatch;
    }
    if stderr.contains("Connection refused")
        || stderr.contains("Connection reset")
        || stderr.contains("closed by remote host")
        || stderr.contains("kex_exchange_identification")
    {
        return SelfCheck::NotListening;
    }
    let tail: String = {
        let s = stderr.trim();
        let skip = s.chars().count().saturating_sub(300);
        s.chars().skip(skip).collect()
    };
    SelfCheck::Other(if tail.is_empty() {
        format!("退出码 {exit_code},无输出")
    } else {
        tail
    })
}

/// pane 的稳定标识。由 F402-B 映射到 App 里真实的 pane 句柄,这里只当不透明数字。
pub type PaneId = u64;

/// F402-B:App 里 pane 的全局唯一键 = 高 32 位放所在 `Workspace` 的世代号、低 32 位放
/// 世代内的 `layout::PaneId`。
///
/// 只用 pane id 会撞:每个新 `Workspace`(新连接/整标签重连)的 id 都从头计数;世代号
/// 由 App 的 `next_ws_generation` 全局单调分配,世代内 id 由 `alloc_id` 单调分配、不复用,
/// 两者合起来无碰撞。前提是世代号 < 2^32(每次连接才 +1,进程活不到那一天)。
pub fn pane_key(generation: u64, pane: u32) -> PaneId {
    (generation << 32) | u64::from(pane)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Opening,
    Open,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeginError {
    /// 该节点已有链接(开启中或已开启)。
    AlreadyThere,
    /// 调用时刻该节点没有任何已连接的 pane。
    NoPane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    /// 还有别的 pane 在,继续保持。
    Held,
    /// 集合空了:调用方必须走停止漏斗停这条隧道。
    Stop(TunnelId),
    /// 没有这个节点的链接。
    Unknown,
}

struct Link {
    phase: Phase,
    port: Option<u16>,
    panes: BTreeSet<PaneId>,
}

/// 所有节点的 Windows 连接状态。**没有「加入 pane」的入口**:集合只在 `begin` 时一次定下,
/// 此后只减不增,所以重连成功的 pane 不可能把执行权带回来。
#[derive(Default)]
pub struct WinLinks {
    links: BTreeMap<String, Link>,
}

impl WinLinks {
    pub fn begin(
        &mut self,
        node: &str,
        connected: impl IntoIterator<Item = PaneId>,
    ) -> Result<TunnelId, BeginError> {
        if self.links.contains_key(node) {
            return Err(BeginError::AlreadyThere);
        }
        let panes: BTreeSet<PaneId> = connected.into_iter().collect();
        if panes.is_empty() {
            return Err(BeginError::NoPane);
        }
        self.links.insert(
            node.to_string(),
            Link {
                phase: Phase::Opening,
                port: None,
                panes,
            },
        );
        Ok(TunnelId::hidden_for(node))
    }

    pub fn set_open(&mut self, node: &str, port: u16) {
        if let Some(l) = self.links.get_mut(node) {
            l.phase = Phase::Open;
            l.port = Some(port);
        }
    }

    /// (已开启数, 开启中数),给状态栏用。
    pub fn counts(&self) -> (usize, usize) {
        let open = self
            .links
            .values()
            .filter(|l| l.phase == Phase::Open)
            .count();
        (open, self.links.len() - open)
    }

    pub fn phase(&self, node: &str) -> Option<Phase> {
        self.links.get(node).map(|l| l.phase)
    }

    pub fn port(&self, node: &str) -> Option<u16> {
        self.links.get(node).and_then(|l| l.port)
    }

    pub fn node_of(&self, id: TunnelId) -> Option<String> {
        self.links
            .keys()
            .find(|k| TunnelId::hidden_for(k) == id)
            .cloned()
    }

    /// pane 关闭 / 进入断线重连 / 换节点 / 所在标签关闭。
    pub fn pane_left(&mut self, node: &str, pane: PaneId) -> Leave {
        let Some(l) = self.links.get_mut(node) else {
            return Leave::Unknown;
        };
        l.panes.remove(&pane);
        if l.panes.is_empty() {
            Leave::Stop(TunnelId::hidden_for(node))
        } else {
            Leave::Held
        }
    }

    /// 所有 `(节点, pane)` 成员。App 按 pane 找它在哪些链接里(一块 pane 只连一台机器,
    /// 但这里不依赖这一点:在几个就离开几个)。
    pub fn members(&self) -> Vec<(String, PaneId)> {
        self.links
            .iter()
            .flat_map(|(k, l)| l.panes.iter().map(move |p| (k.clone(), *p)))
            .collect()
    }

    /// 调用方已经把这条隧道停了(或确认它已终止):移除链接。
    pub fn stopped(&mut self, node: &str) {
        self.links.remove(node);
    }

    /// 隐藏隧道自己进了 `Failed`(断即终止)。返回它属于哪个节点;只报一次。
    pub fn tunnel_failed(&mut self, id: TunnelId) -> Option<String> {
        let node = self.node_of(id)?;
        self.links.remove(&node);
        Some(node)
    }

    /// 周期对账:返回**必须停掉**的隐藏隧道 id ——
    /// ① 集合已空却还在的链接(该停的入口没调,F401 教训);
    /// ② 运行表里有、`WinLinks` 却不认识的保留区 id。
    pub fn reconcile(&self, running: &[TunnelId]) -> Vec<TunnelId> {
        let mut out: Vec<TunnelId> = self
            .links
            .iter()
            .filter(|(_, l)| l.panes.is_empty())
            .map(|(k, _)| TunnelId::hidden_for(k))
            .collect();
        for id in running {
            if id.is_hidden() && self.node_of(*id).is_none() && !out.contains(id) {
                out.push(*id);
            }
        }
        out
    }

    #[cfg(test)]
    fn force_empty_for_test(&mut self, node: &str) {
        if let Some(l) = self.links.get_mut(node) {
            l.panes.clear();
        }
    }
}

/// 端口顺延候选:2222 起共 20 个(2222..=2241)。
pub fn port_candidates() -> impl Iterator<Item = u16> {
    2222..2242
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupParamError {
    BadSid,
    BadWinUser,
    BadNodeTag,
    BadPubkey(PubKeyError),
    /// 编码后超出 CreateProcess 命令行上限(32767 字符,留余量)。
    TooLong,
}

/// 校验 Windows SID:整串 `^S-1-\d+(-\d+)+$`,不含任何空白/引号。
pub fn validate_sid(s: &str) -> Result<&str, SetupParamError> {
    let Some(rest) = s.strip_prefix("S-1-") else {
        return Err(SetupParamError::BadSid);
    };
    let groups: Vec<&str> = rest.split('-').collect();
    let ok = groups.len() >= 2
        && groups
            .iter()
            .all(|g| !g.is_empty() && g.bytes().all(|b| b.is_ascii_digit()));
    if ok {
        Ok(s)
    } else {
        Err(SetupParamError::BadSid)
    }
}

/// 校验 Windows 用户名:1..=64 个 `[A-Za-z0-9._ -]`,首尾不得为空格。
pub fn validate_win_user(s: &str) -> Result<&str, SetupParamError> {
    let ok = (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b' ' | b'-'))
        && !s.starts_with(' ')
        && !s.ends_with(' ');
    if ok {
        Ok(s)
    } else {
        Err(SetupParamError::BadWinUser)
    }
}

fn validate_node_tag(s: &str) -> Result<&str, SetupParamError> {
    if s.len() == 8 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(s)
    } else {
        Err(SetupParamError::BadNodeTag)
    }
}

/// 解析 `ssh_host_ed25519_key.pub` 的内容:取首行,走 `validate_pubkey`,返回规整串。
pub fn parse_host_pub(text: &str) -> Result<String, PubKeyError> {
    validate_pubkey(text.lines().next().unwrap_or(""))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupParams {
    pub pubkey: String,
    pub node_tag: String,
    pub grant_sid: String,
    pub authorize_only: bool,
}

/// 把参数以 `$PubKey='..'; $NodeTag='..'; ...` 的形式前置,脚本正文包成 `& { <正文> } -PubKey $PubKey ...`
/// 调用,得到要编码的完整脚本。值先过各自的校验(都不含单引号),所以单引号字面量里无需转义。
///
/// 为什么包一层:`win-setup.ps1` 以 `param(...)` 开头(手工 `-File` 用法要它),而 param 块只能是
/// 脚本块的第一条语句,直接接在赋值语句后面不成立;包成脚本块再按参数调用,两种用法共用同一份正文。
/// 正文开头的 UTF-8 BOM(`include_str!` 会带上)要剥掉:它进了脚本块中间就不再是 BOM,而是一个怪字符。
pub fn elevated_script(p: &SetupParams, body: &str) -> Result<String, SetupParamError> {
    let pubkey = validate_pubkey(&p.pubkey).map_err(SetupParamError::BadPubkey)?;
    let tag = validate_node_tag(&p.node_tag)?;
    let sid = validate_sid(&p.grant_sid)?;
    let body = body.strip_prefix('\u{feff}').unwrap_or(body);
    Ok(format!(
        "$PubKey='{pubkey}'; $NodeTag='{tag}'; $GrantSid='{sid}'; $AuthorizeOnly=${}\n\
         & {{\n{body}\n}} -PubKey $PubKey -NodeTag $NodeTag -GrantSid $GrantSid -AuthorizeOnly:$AuthorizeOnly\n",
        p.authorize_only
    ))
}

/// UTF-16LE → base64(`powershell -EncodedCommand` 的格式)。
/// 结果 > 30_000 字符 → Err,免得 Windows 静默截断命令行。
pub fn encoded_command(script: &str) -> Result<String, SetupParamError> {
    use base64::Engine as _;
    let raw: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let enc = base64::engine::general_purpose::STANDARD.encode(raw);
    if enc.len() > 30_000 {
        return Err(SetupParamError::TooLong);
    }
    Ok(enc)
}

/// 节点配置文件(`~/.ssh/mullion-win.config`)头注释前缀;Task 4 的生成器与解析共用。
pub const HOST_PUB_FP_HEADER: &str = "# mullion-win host-pub-fp: ";
/// 指纹 = 主机公钥 base64 体的后 N 个字符。
pub const HOST_PUB_FP_LEN: usize = 16;

/// 主机公钥(`ssh-ed25519 <base64>`)的指纹:base64 体的后 16 个字符。
pub fn host_pub_fp(host_pub: &str) -> String {
    let body = host_pub.split_whitespace().nth(1).unwrap_or("");
    let skip = body.len().saturating_sub(HOST_PUB_FP_LEN);
    body[skip..].to_string()
}

/// 节点上现有配置记录的那台 Windows。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingCfg {
    pub port: u16,
    pub host_pub_fp: String,
}

/// 从 `mullion-win.config` 文本解析指纹头注释与 `Port` 行;缺任一项返回 None。
pub fn parse_existing_cfg(text: &str) -> Option<ExistingCfg> {
    let mut fp = None;
    let mut port = None;
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix(HOST_PUB_FP_HEADER) {
            let v = v.trim();
            if v.len() == HOST_PUB_FP_LEN
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
            {
                fp = Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("Port ") {
            port = v.trim().parse::<u16>().ok();
        }
    }
    Some(ExistingCfg {
        port: port?,
        host_pub_fp: fp?,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    /// 无冲突,可直接继续。
    None,
    /// 配置记录的是另一台 Windows,且其端口此刻有人在听:拒绝覆盖。
    OtherWindowsLive,
    /// 本机另一个 Mullion 实例已开着它。
    OtherInstanceOpen,
    /// 配置记录的是另一台 Windows,但已无人在听:陈旧,调用方覆盖。
    Stale,
}

/// 对照节点上现有配置与本次要连的这台 Windows(`our_host_pub` 为 `ssh-ed25519 <base64>`)。
pub fn conflict_verdict(
    existing: Option<&ExistingCfg>,
    our_host_pub: &str,
    port_listening_on_node: bool,
    other_instance_open: bool,
) -> Conflict {
    if other_instance_open {
        return Conflict::OtherInstanceOpen;
    }
    match existing {
        Some(e) if e.host_pub_fp != host_pub_fp(our_host_pub) => {
            if port_listening_on_node {
                Conflict::OtherWindowsLive
            } else {
                Conflict::Stale
            }
        }
        _ => Conflict::None,
    }
}

/// 「Windows 连接」菜单项的形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinMenu {
    Hidden,
    Start,
    StartDisabled(&'static str),
    Cancel,
    Close,
}

/// 菜单形态判定:平台不支持压过一切,其次是该节点已有的 phase,最后才看能不能开始。
pub fn menu_state(
    supported: bool,
    connected: bool,
    has_session: bool,
    has_node: bool,
    phase: Option<Phase>,
) -> WinMenu {
    if !supported {
        return WinMenu::Hidden;
    }
    match phase {
        Some(Phase::Opening) => WinMenu::Cancel,
        Some(Phase::Open) => WinMenu::Close,
        None if !connected => WinMenu::StartDisabled("这块窗格还没连上"),
        None if !has_session => WinMenu::StartDisabled("请先把这个连接保存为会话"),
        None if !has_node => WinMenu::StartDisabled("这个连接缺少拨号参数"),
        None => WinMenu::Start,
    }
}

/// 状态栏格子文字;没有连接时不显示。
pub fn status_cell_text(open: usize, opening: usize) -> Option<String> {
    match (open, opening) {
        (0, 0) => None,
        (n, 0) => Some(format!("Windows 连接 {n}")),
        (0, m) => Some(format!("Windows 连接 开启中 {m}")),
        (n, m) => Some(format!("Windows 连接 {n}(另 {m} 开启中)")),
    }
}

/// 开启成功后自动复制到剪贴板、并在右下角卡片里展示的提示文字。通用文案,不含端口/用户名。
/// 用户指定只要开头一句(2026-12-09)。
pub fn claude_md_snippet() -> &'static str {
    "## Windows 执行权(win)\n本节点可通过 `~/.local/bin/win` 操作用户的 Windows 机器。\n"
}

#[cfg(test)]
mod tests {
    /// F411:多线路设备经不同线路连上,最终一跳地址不同,但必须是**同一个节点**——
    /// 否则一台机器两个隐藏隧道、两套授权标记(设计 §5)。无 anchor 保持旧键。
    #[test]
    fn a_multi_route_device_is_one_node_whichever_route_it_came_through() {
        let a = node_key_for(Some(("10.0.0.5", 22)), "u", "10.0.0.5", 22);
        let b = node_key_for(Some(("10.0.0.5", 22)), "u", "203.0.113.5", 2222);
        assert_eq!(a, b, "同一 anchor、不同实连地址 → 同键");
        assert_ne!(
            a,
            node_key_for(Some(("10.0.0.6", 22)), "u", "10.0.0.5", 22),
            "不同 anchor → 不同键"
        );
        assert_eq!(
            a,
            node_key("u", "10.0.0.5", 22),
            "anchor 键即第 1 条线路旧键"
        );
        assert_eq!(
            node_key_for(None, "u", "h", 22),
            node_key("u", "h", 22),
            "无 anchor 按实连地址"
        );
    }

    /// 安全:键里不含会话 id。id 会被复用(`Vault::add` 取 max+1,删最大者再建同 id),
    /// 而 F402 确认只增不删;键含 id 则新机器会继承旧确认、跳过风险确认框。
    #[test]
    fn the_node_key_never_embeds_a_reusable_session_id() {
        let k = node_key_for(Some(("a.example", 22)), "u", "x", 1);
        assert!(!k.contains("device:"), "{k}");
        assert_eq!(k, "u@a.example:22");
    }

    use super::*;

    const GOOD: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINi4txAl0f2kFdzZnSvbedotWCWagfp1ALA4VoE0Uwju";

    #[test]
    fn direct_and_proxied_dials_to_the_same_machine_share_one_key() {
        assert_eq!(
            node_key("ubuntu", "Host.EXAMPLE.com ", 22),
            "ubuntu@host.example.com:22"
        );
        assert_ne!(node_key("ubuntu", "h", 22), node_key("root", "h", 22));
        assert_ne!(node_key("ubuntu", "h", 22), node_key("ubuntu", "h", 2222));
    }

    #[test]
    fn the_node_tag_is_8_hex_chars_and_stable() {
        let t = node_tag("ubuntu@192.168.1.77:22");
        assert_eq!(t, "f9775c86"); // = fnv1a64 低 32 位,钉死
        assert_eq!(t.len(), 8);
    }

    #[test]
    fn a_plain_ed25519_key_passes_and_drops_its_comment() {
        assert_eq!(
            validate_pubkey(&format!("{GOOD} mullion-win\n")).unwrap(),
            GOOD
        );
        assert_eq!(validate_pubkey(GOOD).unwrap(), GOOD);
    }

    #[test]
    fn anything_that_could_break_out_of_the_elevated_command_line_is_refused() {
        for bad in [
            format!("{GOOD}' ; calc ; '"),
            format!("{GOOD}\" -Command x"),
            format!("{GOOD} a`b"),
            format!("{GOOD} $(x)"),
            format!("{GOOD}\nssh-ed25519 AAAA"),
            format!("{GOOD} a|b"),
            format!("{GOOD} a&b"),
        ] {
            assert!(
                matches!(validate_pubkey(&bad), Err(PubKeyError::ForbiddenChar(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn only_a_well_formed_ed25519_key_is_accepted() {
        assert_eq!(validate_pubkey("  "), Err(PubKeyError::Empty));
        assert_eq!(
            validate_pubkey("ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQC"),
            Err(PubKeyError::NotEd25519)
        );
        // 长度不对
        assert_eq!(
            validate_pubkey("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIabc"),
            Err(PubKeyError::NotEd25519)
        );
        // 只有一段
        assert_eq!(validate_pubkey("ssh-ed25519"), Err(PubKeyError::NotEd25519));
    }

    #[test]
    fn selfcheck_is_ok_only_with_exit_zero_and_exactly_ok() {
        assert_eq!(classify_selfcheck(0, "ok\r\n", ""), SelfCheck::Ok);
        assert!(matches!(
            classify_selfcheck(0, "okay", ""),
            SelfCheck::Other(_)
        ));
        assert!(matches!(
            classify_selfcheck(1, "ok", ""),
            SelfCheck::Other(_)
        ));
    }

    #[test]
    fn selfcheck_separates_the_failures_that_need_different_actions() {
        assert_eq!(
            classify_selfcheck(
                255,
                "",
                "ssh: connect to host 127.0.0.1 port 2222: Connection refused"
            ),
            SelfCheck::NotListening
        );
        assert_eq!(
            classify_selfcheck(255, "", "chenyu@127.0.0.1: Permission denied (publickey)."),
            SelfCheck::KeyNotAuthorized
        );
        assert_eq!(
            classify_selfcheck(255, "", "Host key verification failed."),
            SelfCheck::HostKeyMismatch
        );
        // sshd 刚起、监听未就绪时的真实表现之一:应重试而不是报失败
        assert_eq!(
            classify_selfcheck(255, "", "Connection closed by remote host"),
            SelfCheck::NotListening
        );
        assert_eq!(
            classify_selfcheck(255, "", "something unexpected"),
            SelfCheck::Other("something unexpected".into())
        );
    }

    /// 只有 ssh 认证失败的 `Permission denied (publickey…)` 才算公钥未登记;
    /// bash 自己的无执行位 / noexec 报错不得触发再授权(那会白弹 UAC)。
    #[test]
    fn a_plain_permission_denied_from_bash_is_not_a_key_problem() {
        let bash = "bash: line 1: /home/u/.local/bin/win: Permission denied";
        assert_eq!(
            classify_selfcheck(126, "", bash),
            SelfCheck::Other(bash.into())
        );
        assert_eq!(
            classify_selfcheck(
                255,
                "",
                "u@127.0.0.1: Permission denied (publickey,keyboard-interactive)."
            ),
            SelfCheck::KeyNotAuthorized
        );
    }

    fn panes(ids: &[u64]) -> Vec<PaneId> {
        ids.to_vec()
    }

    #[test]
    fn begin_registers_the_node_with_the_panes_connected_at_that_moment() {
        let mut l = WinLinks::default();
        let id = l.begin("u@h:22", panes(&[1, 2])).unwrap();
        assert_eq!(id, TunnelId::hidden_for("u@h:22"));
        assert_eq!(l.phase("u@h:22"), Some(Phase::Opening));
        assert_eq!(l.node_of(id).as_deref(), Some("u@h:22"));
    }

    #[test]
    fn a_second_begin_for_the_same_node_is_refused() {
        let mut l = WinLinks::default();
        l.begin("u@h:22", panes(&[1])).unwrap();
        assert_eq!(
            l.begin("u@h:22", panes(&[2])),
            Err(BeginError::AlreadyThere)
        );
    }

    #[test]
    fn begin_with_no_connected_pane_is_refused() {
        let mut l = WinLinks::default();
        assert_eq!(l.begin("u@h:22", panes(&[])), Err(BeginError::NoPane));
    }

    #[test]
    fn the_link_is_held_until_the_last_pane_leaves_then_asks_to_stop() {
        let mut l = WinLinks::default();
        let id = l.begin("u@h:22", panes(&[1, 2])).unwrap();
        l.set_open("u@h:22", 2222);
        assert_eq!(l.pane_left("u@h:22", 1), Leave::Held);
        assert_eq!(l.pane_left("u@h:22", 2), Leave::Stop(id));
    }

    #[test]
    fn a_pane_that_reconnects_does_not_come_back_so_the_link_cannot_resurrect() {
        let mut l = WinLinks::default();
        let id = l.begin("u@h:22", panes(&[1])).unwrap();
        l.set_open("u@h:22", 2222);
        assert_eq!(l.pane_left("u@h:22", 1), Leave::Stop(id)); // 断线 → 关
        l.stopped("u@h:22");
        // 重连成功后没有任何入口把 pane 1 加回去;状态里也不再有这个节点
        assert_eq!(l.phase("u@h:22"), None);
        assert_eq!(l.pane_left("u@h:22", 1), Leave::Unknown);
    }

    #[test]
    fn leaving_a_node_that_is_not_open_or_a_pane_that_was_never_in_it_is_a_noop() {
        let mut l = WinLinks::default();
        assert_eq!(l.pane_left("u@h:22", 1), Leave::Unknown);
        l.begin("u@h:22", panes(&[1])).unwrap();
        assert_eq!(
            l.pane_left("u@h:22", 9),
            Leave::Held,
            "不在集合里的 pane 离开不影响"
        );
    }

    #[test]
    fn a_failed_tunnel_removes_the_link_and_reports_the_id_once() {
        let mut l = WinLinks::default();
        let id = l.begin("u@h:22", panes(&[1])).unwrap();
        assert_eq!(l.tunnel_failed(id), Some("u@h:22".to_string()));
        assert_eq!(l.tunnel_failed(id), None);
        assert_eq!(l.phase("u@h:22"), None);
    }

    #[test]
    fn reconcile_finds_empty_links_and_running_hidden_tunnels_nobody_owns() {
        let mut l = WinLinks::default();
        let a = l.begin("a@h:22", panes(&[1])).unwrap();
        // 模拟「pane 集合空了却没人调停止」:直接清空
        l.force_empty_for_test("a@h:22");
        let stray = TunnelId::hidden_for("ghost@h:22");
        let mut r = l.reconcile(&[a, stray, TunnelId(3)]);
        r.sort();
        let mut want = vec![a, stray];
        want.sort();
        assert_eq!(
            r, want,
            "空集合的链接与无主的隐藏隧道都要停;普通隧道不归这里管"
        );
    }

    #[test]
    fn pane_keys_from_different_generations_never_collide() {
        // 每个新 Workspace 的 pane id 都从头计数:同号 pane 在两代里必须是两个键
        assert_ne!(pane_key(1, 2), pane_key(2, 2));
        assert_ne!(pane_key(1, 2), pane_key(1, 3));
        assert_eq!(pane_key(7, 5), pane_key(7, 5));
        // 低 32 位装满也不会溢进世代那一半
        assert_ne!(pane_key(1, u32::MAX), pane_key(2, 0));
    }

    #[test]
    fn members_lists_every_pane_of_every_link_and_shrinks_as_panes_leave() {
        let mut l = WinLinks::default();
        l.begin("a@h:22", panes(&[1, 2])).unwrap();
        l.begin("b@h:22", panes(&[3])).unwrap();
        let mut m = l.members();
        m.sort();
        assert_eq!(
            m,
            vec![
                ("a@h:22".to_string(), 1),
                ("a@h:22".to_string(), 2),
                ("b@h:22".to_string(), 3)
            ]
        );
        l.pane_left("a@h:22", 1);
        l.stopped("b@h:22");
        assert_eq!(l.members(), vec![("a@h:22".to_string(), 2)]);
    }

    const HOST_PUB: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINwl3vTwwSXKnMYfTFdoP9rOWW/Xer9L0mbu51wKnu4D";

    fn sample() -> SetupParams {
        SetupParams {
            pubkey: HOST_PUB.into(),
            node_tag: "0123abcd".into(),
            grant_sid: "S-1-5-21-1-2-3-1001".into(),
            authorize_only: false,
        }
    }

    fn b64_decode(s: &str) -> Vec<u8> {
        let v = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("非 base64 字符"),
        };
        let mut out = Vec::new();
        let (mut acc, mut bits) = (0u32, 0);
        for c in s.bytes().filter(|&c| c != b'=') {
            acc = (acc << 6) | u32::from(v(c));
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
                acc &= (1 << bits) - 1;
            }
        }
        out
    }

    #[test]
    fn ports_start_at_2222_and_stop_after_20() {
        let v: Vec<u16> = port_candidates().collect();
        assert_eq!(v.first(), Some(&2222));
        assert_eq!(v.len(), 20);
        assert_eq!(v.last(), Some(&2241));
    }

    #[test]
    fn sid_and_username_validators_reject_injection() {
        assert!(validate_sid("S-1-5-21-1004336348-1177238915-682003330-1001").is_ok());
        for bad in [
            "",
            "S-1-5",
            "S-1-5-21-1 -Foo",
            "S-1-5-21-1;calc",
            "x S-1-5-21-1",
            "S-1-5-21-1\n",
            "S-1-5-",
            "S-1--5",
            "S-1-5-21-1'",
        ] {
            assert!(validate_sid(bad).is_err(), "{bad:?}");
        }
        assert!(validate_win_user("chenyu").is_ok());
        assert!(validate_win_user("John Doe").is_ok());
        assert!(validate_win_user("a.b_c-d").is_ok());
        let long = "x".repeat(65);
        for bad in [
            "", "a\"b", "a'b", "a$b", "a\nb", "a`b", " a", "a ", "a\tb", "中文", &long,
        ] {
            assert!(validate_win_user(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn host_pub_line_is_parsed_and_normalized() {
        assert_eq!(
            parse_host_pub(&format!("{HOST_PUB} root@HOST\r\n")).unwrap(),
            HOST_PUB
        );
        assert!(parse_host_pub("ssh-rsa AAAA").is_err());
        assert!(parse_host_pub("").is_err());
    }

    #[test]
    fn encoded_command_is_utf16le_base64_and_fits_the_command_line() {
        let enc = encoded_command("Write-Output 'é'").unwrap();
        let raw = b64_decode(&enc);
        let u16s: Vec<u16> = raw
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(String::from_utf16(&u16s).unwrap(), "Write-Output 'é'");
        // 超过命令行上限必须拒绝,而不是让 Windows 静默截断
        assert_eq!(
            encoded_command(&"x".repeat(20_000)),
            Err(SetupParamError::TooLong)
        );
    }

    #[test]
    fn elevated_script_prepends_only_validated_values() {
        let s = elevated_script(
            &SetupParams {
                authorize_only: true,
                ..sample()
            },
            "# body",
        )
        .unwrap();
        assert!(s.starts_with(&format!(
            "$PubKey='{HOST_PUB}'; $NodeTag='0123abcd'; $GrantSid='S-1-5-21-1-2-3-1001'; $AuthorizeOnly=$true\n"
        )));
        assert!(s.ends_with(
            "\n& {\n# body\n} -PubKey $PubKey -NodeTag $NodeTag -GrantSid $GrantSid -AuthorizeOnly:$AuthorizeOnly\n"
        ));
        // include_str! 读进来的 BOM 不得进到脚本块中间
        let with_bom = elevated_script(&sample(), "\u{feff}# body").unwrap();
        assert!(!with_bom.contains('\u{feff}'));
        assert!(with_bom.contains("& {\n# body\n}"));
        assert!(elevated_script(&sample(), "")
            .unwrap()
            .contains("$AuthorizeOnly=$false"));
        for bad in [
            SetupParams {
                node_tag: "x';calc".into(),
                ..sample()
            },
            SetupParams {
                node_tag: "0123ABCD".into(),
                ..sample()
            },
            SetupParams {
                node_tag: "0123abcd ".into(),
                ..sample()
            },
            SetupParams {
                grant_sid: "S-1-5-21-1';calc".into(),
                ..sample()
            },
            SetupParams {
                pubkey: format!("{HOST_PUB}' ;calc"),
                ..sample()
            },
        ] {
            assert!(elevated_script(&bad, "").is_err(), "{bad:?}");
        }
    }

    fn cfg_text(fp: &str, port: u16) -> String {
        format!("{HOST_PUB_FP_HEADER}{fp}\nHost win\n  HostName 127.0.0.1\n  Port {port}\n")
    }

    #[test]
    fn host_pub_fp_is_the_last_16_chars_of_the_base64_body() {
        assert_eq!(host_pub_fp(HOST_PUB), "er9L0mbu51wKnu4D");
        assert_eq!(host_pub_fp(HOST_PUB).len(), HOST_PUB_FP_LEN);
    }

    #[test]
    fn existing_cfg_round_trips_through_the_header_and_port_line() {
        let fp = host_pub_fp(HOST_PUB);
        assert_eq!(
            parse_existing_cfg(&cfg_text(&fp, 2230)),
            Some(ExistingCfg {
                port: 2230,
                host_pub_fp: fp
            })
        );
        assert_eq!(parse_existing_cfg("Host win\n  Port 2222\n"), None);
        assert_eq!(
            parse_existing_cfg(&format!("{HOST_PUB_FP_HEADER}abcdefghijklmnop\n")),
            None
        );
        assert_eq!(parse_existing_cfg(&cfg_text("short", 2222)), None);
    }

    fn existing(pub_line: &str) -> ExistingCfg {
        ExistingCfg {
            port: 2222,
            host_pub_fp: host_pub_fp(pub_line),
        }
    }

    const OTHER_PUB: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINi4txAl0f2kFdzZnSvbedotWCWagfp1ALA4VoE0Uwju";

    #[test]
    fn verdict_none_when_no_config_or_same_windows() {
        assert_eq!(
            conflict_verdict(None, HOST_PUB, true, false),
            Conflict::None
        );
        assert_eq!(
            conflict_verdict(Some(&existing(HOST_PUB)), HOST_PUB, true, false),
            Conflict::None
        );
    }

    #[test]
    fn verdict_other_instance_open_wins_over_everything() {
        assert_eq!(
            conflict_verdict(Some(&existing(OTHER_PUB)), HOST_PUB, true, true),
            Conflict::OtherInstanceOpen
        );
        assert_eq!(
            conflict_verdict(None, HOST_PUB, false, true),
            Conflict::OtherInstanceOpen
        );
    }

    #[test]
    fn verdict_other_windows_live_when_fp_differs_and_port_is_listening() {
        assert_eq!(
            conflict_verdict(Some(&existing(OTHER_PUB)), HOST_PUB, true, false),
            Conflict::OtherWindowsLive
        );
    }

    #[test]
    fn verdict_stale_when_fp_differs_and_nobody_listens() {
        assert_eq!(
            conflict_verdict(Some(&existing(OTHER_PUB)), HOST_PUB, false, false),
            Conflict::Stale
        );
    }

    #[test]
    fn claude_md_snippet_is_generic() {
        let s = claude_md_snippet();
        assert!(s.contains("Windows 执行权(win)") && s.contains("`~/.local/bin/win`"));
        assert!(!s.chars().any(|c| c.is_ascii_digit()), "不得含端口号");
        assert!(!s.contains('@'), "不得含用户名@主机");
    }

    #[test]
    fn menu_state_branches() {
        use Phase::*;
        let m = menu_state;
        assert_eq!(m(false, true, true, true, None), WinMenu::Hidden);
        assert_eq!(m(false, true, true, true, Some(Open)), WinMenu::Hidden);
        assert_eq!(
            m(false, false, false, false, Some(Opening)),
            WinMenu::Hidden
        );
        assert_eq!(m(true, false, true, true, Some(Opening)), WinMenu::Cancel);
        assert_eq!(m(true, false, false, false, Some(Open)), WinMenu::Close);
        assert!(
            matches!(m(true, false, true, true, None), WinMenu::StartDisabled(s) if s.contains("没连上"))
        );
        assert!(
            matches!(m(true, true, false, true, None), WinMenu::StartDisabled(s) if s.contains("保存"))
        );
        assert!(
            matches!(m(true, true, true, false, None), WinMenu::StartDisabled(s) if s.contains("拨号"))
        );
        assert_eq!(m(true, true, true, true, None), WinMenu::Start);
    }

    #[test]
    fn status_cell_text_forms() {
        assert_eq!(status_cell_text(0, 0), None);
        assert_eq!(status_cell_text(2, 0).as_deref(), Some("Windows 连接 2"));
        assert_eq!(
            status_cell_text(0, 1).as_deref(),
            Some("Windows 连接 开启中 1")
        );
        assert_eq!(
            status_cell_text(2, 1).as_deref(),
            Some("Windows 连接 2(另 1 开启中)")
        );
    }

    #[test]
    fn counts_split_open_and_opening() {
        let mut l = WinLinks::default();
        assert_eq!(l.counts(), (0, 0));
        l.begin("a@h:22", [1]).unwrap();
        l.begin("b@h:22", [2]).unwrap();
        assert_eq!(l.counts(), (0, 2));
        l.set_open("a@h:22", 1000);
        assert_eq!(l.counts(), (1, 1));
    }
}
