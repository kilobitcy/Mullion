//! F402-C2:本机 Windows IO(SCM 探测、读主机公钥、`ShellExecuteExW runas` 提权装配、
//! 写辅助件并现编 DLL)与其纯函数。
//!
//! 纯函数两平台都编都测;IO 函数仅 Windows 实现,其余平台一律 `Err("仅 Windows 支持")`。
//! **Windows 部分本机 Linux 不编译,只过交叉编译,未实机验证,需人工确认。**

use crate::win_open::{EnsureMode, Probe};
use std::path::{Path, PathBuf};

/// 辅助件目录:`<LOCALAPPDATA>/mullion-win`(与 `scripts/win-exec/win` 的 `$mw` 同址)。
pub fn helper_dir(local_app_data: &Path) -> PathBuf {
    local_app_data.join("mullion-win")
}

/// 本节点「已登记公钥」标记文件名。
pub fn authorized_marker(tag: &str) -> String {
    format!("authorized-{tag}")
}

/// 辅助件是否可跳过现编:登记的哈希与当前一致且 DLL 在。
pub fn helpers_up_to_date(stored: Option<&str>, current: &str, dll_exists: bool) -> bool {
    dll_exists && stored == Some(current)
}

/// 现编 `MullionWin.dll` 的 powershell 参数,口径同 `win install`。
pub fn compile_ps_args(cs_path: &Path, dll_path: &Path) -> Vec<String> {
    let q = |p: &Path| p.to_string_lossy().replace('\'', "''");
    let cmd = format!(
        "Add-Type -TypeDefinition (Get-Content '{}' -Raw -Encoding UTF8) \
         -ReferencedAssemblies System.Drawing -OutputAssembly '{}' -OutputType Library",
        q(cs_path),
        q(dll_path)
    );
    ["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"]
        .into_iter()
        .map(String::from)
        .chain(std::iter::once(cmd))
        .collect()
}

/// 提权 powershell 的参数串;`encoded` 只许 base64 字符,防参数注入。
pub fn elevate_args(encoded: &str) -> Result<String, String> {
    let ok = !encoded.is_empty()
        && encoded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
    if !ok {
        return Err("提权参数含非法字符".into());
    }
    Ok(format!(
        "-NoProfile -ExecutionPolicy Bypass -EncodedCommand {encoded}"
    ))
}

/// 解析 `whoami /user /fo csv /nh` 输出里的 SID(第二列)。
pub fn parse_whoami_sid(csv: &str) -> Result<String, String> {
    let line = csv.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let col = line
        .rsplit(',')
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('"');
    crate::win_link::validate_sid(col)
        .map(str::to_string)
        .map_err(|_| "无法识别当前 Windows 用户的 SID".to_string())
}

/// 提权/辅助进程用到的系统工具。一律按 System32 绝对路径启动,不走 PATH/当前目录搜索
/// (防同名 exe 劫持;`runas` 提权时劫持即拿到管理员)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysTool {
    Whoami,
    PowerShell,
}

/// 由 `%SystemRoot%` 得 System32 目录。缺失、空、或不是 `X:\…` / `\\…` 形式的绝对路径 → None
/// (调用方改用 `GetSystemDirectoryW`,再不行就报错 —— **绝不回退成裸名**)。
/// 用字符串拼 `\`,两平台结果一致,Linux 上可测。
pub fn system32_from_root(root: Option<&str>) -> Option<String> {
    let r = root?.trim_end_matches(['\\', '/']);
    let b = r.as_bytes();
    let drive_abs = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
    let unc = r.starts_with(r"\\");
    // `C:` 本身被 trim 成两字节时也不算(`C:\` 去尾斜杠后剩 `C:`)
    let bare_drive = b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    if !(drive_abs || unc || bare_drive) || r.split('\\').any(|s| s == "..") {
        return None;
    }
    Some(format!(r"{r}\System32"))
}

/// System32 目录下某个工具的绝对路径。
pub fn sys_tool_path(system32: &str, tool: SysTool) -> String {
    let rel = match tool {
        SysTool::Whoami => "whoami.exe",
        SysTool::PowerShell => r"WindowsPowerShell\v1.0\powershell.exe",
    };
    format!(r"{}\{rel}", system32.trim_end_matches(['\\', '/']))
}

/// 现编 DLL 的错误输出取末 300 字(去首尾空白),给用户看。
pub fn compile_err_tail(text: &str) -> String {
    let t = text.trim();
    let skip = t.chars().count().saturating_sub(300);
    t.chars().skip(skip).collect()
}

/// `sshd_config` 里是否有 Mullion 装配标记。
pub fn sshd_config_has_marker(text: &str) -> bool {
    text.contains("# mullion-win BEGIN")
}

/// F-2:`ensure` 拿到装配锁之后的实际模式。等锁期间前一个流程可能已经装好(取消后重开、
/// 两个节点并发开启),此时照旧计划提权就是白弹一次 UAC。
///
/// - `requested == Skip`:不提权,也不重探;
/// - 否则以重探结果为准(可降可升;重探报错/拒绝 → 中止,不按旧计划动 sshd);
/// - `reauth`(自检判「公钥未登记」后的再授权):标记在而公钥确实没登记,重探必说 Skip,
///   此时不许降,至少 `AuthorizeOnly`。
pub fn replan_under_lock(
    requested: EnsureMode,
    reauth: bool,
    reprobe: impl FnOnce() -> Result<EnsureMode, String>,
) -> Result<EnsureMode, String> {
    if requested == EnsureMode::Skip {
        return Ok(EnsureMode::Skip);
    }
    Ok(match reprobe()? {
        EnsureMode::Skip if reauth => EnsureMode::AuthorizeOnly,
        m => m,
    })
}

/// 未提权读本机主机公钥文件的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPub {
    Missing,
    /// 文件在但没有读权限:Win32-OpenSSH 的 `ssh-keygen -A` 以 mkstemp(0600)建它,ACL 只有
    /// SYSTEM/Administrators。不是故障 —— 提权一次由 `win-setup.ps1` 给当前用户加只读。
    Denied,
    /// 规整串(`ssh-ed25519 <base64>`)。
    Key(String),
}

pub fn classify_host_pub(read: std::io::Result<String>) -> Result<HostPub, String> {
    use std::io::ErrorKind;
    match read {
        Ok(t) => crate::win_link::parse_host_pub(&t)
            .map(HostPub::Key)
            .map_err(|e| format!("本机主机公钥内容无效:{e:?}")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(HostPub::Missing),
        Err(e) if e.kind() == ErrorKind::PermissionDenied => Ok(HostPub::Denied),
        Err(e) => Err(format!("读取本机主机公钥失败:{e}")),
    }
}

/// 本机事实 + 主机公钥(文件在且读得到时)+ 当前用户名。
pub fn probe(tag: &str) -> Result<Probe, String> {
    imp::probe(tag)
}

/// 按 mode 提权装配(Skip 不提权),成功返回规整的主机公钥。全程持进程内装配锁
/// (与 `prepare_helpers` 互斥),拿到锁后按 `replan_under_lock` 重定实际模式。
/// 阻塞(等锁、等 UAC 与脚本跑完,最长 10 分钟)——**只能在 spawn_blocking 里调**。
pub fn ensure(
    mode: EnsureMode,
    reauth: bool,
    node_pubkey: &str,
    tag: &str,
) -> Result<String, String> {
    imp::ensure(mode, reauth, node_pubkey, tag)
}

/// 写 desktop.ps1 / MullionWin.cs,按 `helpers_up_to_date` 决定是否现编 DLL(60s 超时)。
/// 全程持装配锁(两个流程并发写同一批文件/同编一个 DLL 会互相踩)。阻塞。
pub fn prepare_helpers() -> Result<(), String> {
    imp::prepare_helpers()
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::{host_sshd, win_assets, win_link};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_CANCELLED, HANDLE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// 进程句柄守卫:所有路径都保证 CloseHandle。
    struct ProcHandle(HANDLE);
    impl Drop for ProcHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn env_path(name: &str) -> Result<PathBuf, String> {
        std::env::var_os(name)
            .map(PathBuf::from)
            .ok_or_else(|| format!("缺少环境变量 {name}"))
    }

    fn local_helper_dir() -> Result<PathBuf, String> {
        Ok(helper_dir(&env_path("LOCALAPPDATA")?))
    }

    fn host_pub_path() -> Result<PathBuf, String> {
        Ok(env_path("ProgramData")?
            .join("ssh")
            .join("ssh_host_ed25519_key.pub"))
    }

    fn read_host_pub() -> Result<HostPub, String> {
        classify_host_pub(std::fs::read_to_string(host_pub_path()?))
    }

    /// 提权装配与现编辅助件的进程内互斥锁。只在 spawn_blocking 线程里拿,不碰事件循环。
    static SETUP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn setup_lock() -> std::sync::MutexGuard<'static, ()> {
        // 前一个持锁线程 panic 不影响锁保护的东西(锁只用来排队),照常拿
        SETUP_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 本机此刻的规划(`probe` 与锁内重探同一份逻辑)。
    fn plan_now(tag: &str) -> Result<Result<EnsureMode, String>, String> {
        let sshd_exists = host_sshd::exists()?;
        let sshd_running = sshd_exists && host_sshd::state() == host_sshd::SshdState::Running;
        let cfg_marker = env_path("ProgramData")
            .ok()
            .and_then(|d| std::fs::read_to_string(d.join("ssh").join("sshd_config")).ok())
            .is_some_and(|t| sshd_config_has_marker(&t));
        let authorized = local_helper_dir()?.join(authorized_marker(tag)).exists();
        let can_start_stop = sshd_exists && host_sshd::can_control()?;
        Ok(crate::win_open::plan_windows(crate::win_open::WinFacts {
            sshd_exists,
            sshd_running,
            cfg_marker,
            authorized_marker: authorized,
            can_start_stop,
            host_pub_unreadable: read_host_pub()? == HostPub::Denied,
        }))
    }

    pub fn probe(tag: &str) -> Result<Probe, String> {
        let mode = plan_now(tag)?;
        let user =
            std::env::var("USERNAME").map_err(|_| "读不到当前 Windows 用户名".to_string())?;
        win_link::validate_win_user(&user)
            .map_err(|_| "当前 Windows 用户名含不支持的字符".to_string())?;
        // Denied 与 Missing 同样当「还没有」:plan_now 已据此安排提权,装配后 ensure 再读
        let host_pub = match read_host_pub()? {
            HostPub::Key(k) => Some(k),
            HostPub::Missing | HostPub::Denied => None,
        };
        Ok(Probe {
            mode,
            host_pub,
            win_user: user,
        })
    }

    /// System32 目录:先 `%SystemRoot%`,读不到/不合法再问 `GetSystemDirectoryW`;都不行就报错。
    fn system32_dir() -> Result<String, String> {
        let env = std::env::var("SystemRoot").ok();
        if let Some(d) = system32_from_root(env.as_deref()) {
            return Ok(d);
        }
        let mut buf = [0u16; 260];
        let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 || n >= buf.len() {
            return Err("找不到 Windows 系统目录".into());
        }
        Ok(String::from_utf16_lossy(&buf[..n]))
    }

    fn sys_tool(tool: SysTool) -> Result<String, String> {
        Ok(sys_tool_path(&system32_dir()?, tool))
    }

    fn current_sid() -> Result<String, String> {
        let out = Command::new(sys_tool(SysTool::Whoami)?)
            .args(["/user", "/fo", "csv", "/nh"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("无法执行 whoami:{e}"))?;
        parse_whoami_sid(&String::from_utf8_lossy(&out.stdout))
    }

    /// 弹 UAC 跑脚本并等它结束,返回退出码。
    fn run_elevated(args: &str) -> Result<u32, String> {
        let verb = wide("runas");
        let file = wide(&sys_tool(SysTool::PowerShell)?);
        let params = wide(args);
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = 1; // SW_SHOWNORMAL:让用户看得见脚本在干什么
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            let code = unsafe { GetLastError() };
            return Err(if code == ERROR_CANCELLED {
                "你取消了管理员授权".to_string()
            } else {
                format!("无法请求管理员权限(错误 {code})")
            });
        }
        let h = ProcHandle(info.hProcess);
        if h.0.is_null() {
            return Err("无法取得提权进程句柄".into());
        }
        if unsafe { WaitForSingleObject(h.0, 600_000) } != WAIT_OBJECT_0 {
            return Err("等待提权脚本超时".into());
        }
        let mut code = 0u32;
        if unsafe { GetExitCodeProcess(h.0, &mut code) } == 0 {
            return Err("读不到提权脚本的退出码".into());
        }
        Ok(code)
    }

    pub fn ensure(
        mode: EnsureMode,
        reauth: bool,
        node_pubkey: &str,
        tag: &str,
    ) -> Result<String, String> {
        let _lock = setup_lock();
        let mode = replan_under_lock(mode, reauth, || plan_now(tag)?)?;
        if mode != EnsureMode::Skip {
            let params = win_link::SetupParams {
                pubkey: node_pubkey.to_string(),
                node_tag: tag.to_string(),
                grant_sid: current_sid()?,
                authorize_only: mode == EnsureMode::AuthorizeOnly,
            };
            let script = win_link::elevated_script(&params, win_assets::SETUP_PS1)
                .map_err(|e| format!("装配参数无效:{e:?}"))?;
            let encoded =
                win_link::encoded_command(&script).map_err(|e| format!("装配脚本过长:{e:?}"))?;
            let code = run_elevated(&elevate_args(&encoded)?)?;
            if code != 0 {
                return Err(format!("装配脚本失败(退出码 {code}),详见刚才弹出的窗口"));
            }
            let dir = local_helper_dir()?;
            std::fs::create_dir_all(&dir).map_err(|e| format!("创建辅助目录失败:{e}"))?;
            std::fs::write(dir.join(authorized_marker(tag)), "")
                .map_err(|e| format!("写授权标记失败:{e}"))?;
        }
        // 服务刚起时公钥可能还没生成:最多等 5 次 × 500ms。
        for i in 0..5 {
            match read_host_pub()? {
                HostPub::Key(k) => return Ok(k),
                // 装配脚本授权失败会自己报错退出,走到这里只可能是没提权的 Skip 途中文件被重建
                HostPub::Denied => {
                    return Err(
                        "本机 sshd 主机公钥没有读取权限,请再点一次「开启 Windows 连接」重新授权"
                            .into(),
                    )
                }
                HostPub::Missing => {}
            }
            if i < 4 {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        Err("读不到本机 sshd 主机公钥".into())
    }

    pub fn prepare_helpers() -> Result<(), String> {
        let _lock = setup_lock();
        let dir = local_helper_dir()?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建辅助目录失败:{e}"))?;
        let cs = dir.join("MullionWin.cs");
        let dll = dir.join("MullionWin.dll");
        let hash_file = dir.join("helper.hash");
        std::fs::write(dir.join("desktop.ps1"), win_assets::DESKTOP_PS1)
            .map_err(|e| format!("写 desktop.ps1 失败:{e}"))?;
        std::fs::write(&cs, win_assets::MULLION_WIN_CS)
            .map_err(|e| format!("写 MullionWin.cs 失败:{e}"))?;
        let current = win_assets::helper_hash();
        let stored = std::fs::read_to_string(&hash_file).ok();
        if helpers_up_to_date(stored.as_deref().map(str::trim), &current, dll.exists()) {
            return Ok(());
        }
        // stderr 落临时文件而不是管道:管道没人读,输出一多 powershell 就卡在写上,
        // 只能等 60s 超时且拿不到真错;文件不会写满,超时/失败都能读到末尾。
        let err_path = dir.join("compile.err");
        let err_file =
            std::fs::File::create(&err_path).map_err(|e| format!("创建编译日志失败:{e}"))?;
        let read_err = || {
            compile_err_tail(&crate::win_run::decode_remote(
                &std::fs::read(&err_path).unwrap_or_default(),
            ))
        };
        let mut child = Command::new(sys_tool(SysTool::PowerShell)?)
            .args(compile_ps_args(&cs, &dll))
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(err_file))
            .spawn()
            .map_err(|e| format!("无法启动 powershell:{e}"))?;
        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if start.elapsed() > Duration::from_secs(60) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("编译辅助件超时(60s):{}", read_err()));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => return Err(format!("等待编译进程失败:{e}")),
            }
        };
        if !status.success() {
            return Err(format!("编译辅助件失败:{}", read_err()));
        }
        std::fs::write(&hash_file, current).map_err(|e| format!("写 helper.hash 失败:{e}"))?;
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn probe(_tag: &str) -> Result<Probe, String> {
        Err("仅 Windows 支持".into())
    }
    pub fn ensure(_m: EnsureMode, _r: bool, _k: &str, _tag: &str) -> Result<String, String> {
        Err("仅 Windows 支持".into())
    }
    pub fn prepare_helpers() -> Result<(), String> {
        Err("仅 Windows 支持".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_dir_is_under_local_app_data() {
        assert_eq!(
            helper_dir(Path::new("/x/Local")),
            Path::new("/x/Local").join("mullion-win")
        );
    }

    #[test]
    fn authorized_marker_carries_the_tag() {
        assert_eq!(authorized_marker("0a1b2c3d"), "authorized-0a1b2c3d");
    }

    #[test]
    fn helpers_are_up_to_date_only_when_all_three_hold() {
        assert!(helpers_up_to_date(Some("h"), "h", true));
        assert!(!helpers_up_to_date(None, "h", true));
        assert!(!helpers_up_to_date(Some("old"), "h", true));
        assert!(!helpers_up_to_date(Some("h"), "h", false));
    }

    #[test]
    fn compile_args_match_win_install_and_double_single_quotes() {
        let a = compile_ps_args(Path::new("C:/a/M.cs"), Path::new("C:/a/M.dll"));
        assert_eq!(
            &a[..4],
            ["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"]
        );
        assert_eq!(a.len(), 5);
        assert_eq!(
            a[4],
            "Add-Type -TypeDefinition (Get-Content 'C:/a/M.cs' -Raw -Encoding UTF8) \
             -ReferencedAssemblies System.Drawing -OutputAssembly 'C:/a/M.dll' -OutputType Library"
        );
        let q = compile_ps_args(Path::new("C:/o'neil/M.cs"), Path::new("C:/o'neil/M.dll"));
        assert!(q[4].contains("'C:/o''neil/M.cs'") && q[4].contains("'C:/o''neil/M.dll'"));
    }

    #[test]
    fn elevate_args_accepts_base64_only() {
        assert_eq!(
            elevate_args("QUJD+/==").unwrap(),
            "-NoProfile -ExecutionPolicy Bypass -EncodedCommand QUJD+/=="
        );
        assert!(elevate_args("").is_err());
        assert!(elevate_args("abc; calc").is_err());
        assert!(elevate_args("abc\"").is_err());
    }

    #[test]
    fn whoami_sid_is_the_second_csv_column() {
        let out = "\"DESKTOP-1\\me\",\"S-1-5-21-1-2-3-1001\"\r\n";
        assert_eq!(parse_whoami_sid(out).unwrap(), "S-1-5-21-1-2-3-1001");
        assert!(parse_whoami_sid("").is_err());
        assert!(parse_whoami_sid("\"a\",\"not-a-sid\"").is_err());
        assert!(parse_whoami_sid("\"a\",\"S-1-5-21'; calc\"").is_err());
    }

    #[test]
    fn system_tools_are_absolute_paths_under_system32() {
        let sys = system32_from_root(Some(r"C:\Windows")).unwrap();
        assert_eq!(sys, r"C:\Windows\System32");
        // 末尾带反斜杠不得叠出 `\\`
        assert_eq!(
            system32_from_root(Some(r"D:\WinNT\")).unwrap(),
            r"D:\WinNT\System32"
        );
        assert_eq!(
            sys_tool_path(&sys, SysTool::Whoami),
            r"C:\Windows\System32\whoami.exe"
        );
        assert_eq!(
            sys_tool_path(&sys, SysTool::PowerShell),
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
        );
        // 缺失/空/相对 → None(调用方改走 GetSystemDirectoryW 或报错),绝不回退成裸名
        assert_eq!(system32_from_root(None), None);
        assert_eq!(system32_from_root(Some("")), None);
        assert_eq!(system32_from_root(Some("Windows")), None);
        assert_eq!(system32_from_root(Some(r"..\x")), None);
        assert_eq!(system32_from_root(Some(r"C:Windows")), None);
    }

    #[test]
    fn replan_under_lock_trusts_the_fresh_probe() {
        use EnsureMode::*;
        let ok = |m| move || Ok(m);
        // 前一个流程已装好:本轮不再弹 UAC(Full → Skip / AuthorizeOnly)
        assert_eq!(replan_under_lock(Full, false, ok(Skip)), Ok(Skip));
        assert_eq!(
            replan_under_lock(Full, false, ok(AuthorizeOnly)),
            Ok(AuthorizeOnly)
        );
        assert_eq!(replan_under_lock(AuthorizeOnly, false, ok(Skip)), Ok(Skip));
        // 期间环境退化:按新事实升级
        assert_eq!(replan_under_lock(AuthorizeOnly, false, ok(Full)), Ok(Full));
        assert_eq!(replan_under_lock(Full, false, ok(Full)), Ok(Full));
        // 自检判「公钥未登记」后的再授权:标记在但公钥确实没登记,重探必然说 Skip —— 不许降
        assert_eq!(
            replan_under_lock(AuthorizeOnly, true, ok(Skip)),
            Ok(AuthorizeOnly)
        );
        assert_eq!(replan_under_lock(AuthorizeOnly, true, ok(Full)), Ok(Full));
        // 重探失败/拒绝:照实中止,不按旧计划去动 sshd
        assert_eq!(
            replan_under_lock(Full, false, || Err("不是 Mullion 配置的".into())),
            Err("不是 Mullion 配置的".into())
        );
        // Skip 不提权,也不重探
        assert_eq!(
            replan_under_lock(Skip, false, || -> Result<EnsureMode, String> {
                panic!("Skip 不该重探")
            }),
            Ok(Skip)
        );
    }

    #[test]
    fn compile_error_tail_keeps_the_last_300_chars() {
        assert_eq!(compile_err_tail("  \r\n"), "");
        assert_eq!(compile_err_tail("  oops\r\n"), "oops");
        let long: String = "头".repeat(10) + &"x".repeat(300);
        assert_eq!(compile_err_tail(&long), "x".repeat(300));
        let cjk = "错".repeat(301);
        assert_eq!(compile_err_tail(&cjk).chars().count(), 300);
    }

    #[test]
    fn sshd_config_marker_is_detected() {
        assert!(sshd_config_has_marker(
            "Port 22\n# mullion-win BEGIN\nPort 2222\n"
        ));
        assert!(!sshd_config_has_marker("Port 22\n"));
    }

    #[test]
    fn an_unreadable_host_pub_is_a_fact_not_a_failure() {
        use std::io::{Error, ErrorKind};
        const K: &str =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINwl3vTwwSXKnMYfTFdoP9rOWW/Xer9L0mbu51wKnu4D";
        assert_eq!(
            classify_host_pub(Ok(format!("{K} SYSTEM@HOST\r\n"))),
            Ok(HostPub::Key(K.into()))
        );
        assert_eq!(
            classify_host_pub(Err(Error::from(ErrorKind::NotFound))),
            Ok(HostPub::Missing)
        );
        // 0.1.153 实报:这里曾直接报「读取本机主机公钥失败:拒绝访问。 (os error 5)」中止
        assert_eq!(
            classify_host_pub(Err(Error::from(ErrorKind::PermissionDenied))),
            Ok(HostPub::Denied)
        );
        assert!(classify_host_pub(Ok("ssh-rsa AAAA".into()))
            .unwrap_err()
            .contains("内容无效"));
        assert!(classify_host_pub(Err(Error::from(ErrorKind::InvalidData)))
            .unwrap_err()
            .contains("读取本机主机公钥失败"));
    }

    #[cfg(not(windows))]
    #[test]
    fn io_is_windows_only_elsewhere() {
        assert_eq!(probe("0a1b2c3d").unwrap_err(), "仅 Windows 支持");
        assert!(ensure(EnsureMode::Skip, false, "k", "0a1b2c3d").is_err());
        assert!(prepare_helpers().is_err());
    }
}
