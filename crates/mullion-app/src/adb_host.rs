//! 本机 adb server 探测、adb.exe 查找与 `adb start-server`(F391 提前并入 F389)。
//! 协议字节的解析在 `mullion-adb`(纯);这里只管 IO 与进程。

use std::ffi::{OsStr, OsString};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use mullion_adb::{body_of, host_request, parse_devices, DeviceStatus};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// 本机 adb server 的固定地址。
pub const SERVER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 5037);

const NOT_RUNNING: &str = "本机 adb 未运行";
const NOT_FOUND: &str = "找不到 adb.exe。请安装 Android SDK Platform-Tools(winget install Google.PlatformTools),装好后重试";

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "adb.exe"
    } else {
        "adb"
    }
}

/// 查本机 adb server 的设备列表。server 回完会关连接,所以读到 EOF
/// (`OKAY` 与长度可能分两次到,只读一次会截断);3 秒超时。
pub async fn query(addr: SocketAddr) -> Result<DeviceStatus, String> {
    let work = async {
        let mut s = tokio::net::TcpStream::connect(addr)
            .await
            .map_err(|_| NOT_RUNNING.to_string())?;
        s.write_all(&host_request("host:devices-l"))
            .await
            .map_err(|e| format!("本机 adb 写入失败:{e}"))?;
        let mut buf = Vec::new();
        // 设备列表至多几 KB;限 64KB,防假 server 灌满内存。
        (&mut s)
            .take(64 * 1024)
            .read_to_end(&mut buf)
            .await
            .map_err(|e| format!("本机 adb 读取失败:{e}"))?;
        let body = body_of(&buf).ok_or_else(|| "本机 adb 回包无法识别".to_string())?;
        Ok(parse_devices(body))
    };
    tokio::time::timeout(Duration::from_secs(3), work)
        .await
        .unwrap_or_else(|_| Err("本机 adb 响应超时".to_string()))
}

/// adb 可执行文件的候选路径(纯,顺序即优先级)。
pub fn candidates(
    path_var: Option<&OsStr>,
    env: impl Fn(&str) -> Option<OsString>,
) -> Vec<PathBuf> {
    let exe = exe_name();
    let mut v: Vec<PathBuf> = path_var
        .map(|p| std::env::split_paths(p).map(|d| d.join(exe)).collect())
        .unwrap_or_default();
    for k in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(root) = env(k) {
            v.push(PathBuf::from(root).join("platform-tools").join(exe));
        }
    }
    if let Some(la) = env("LOCALAPPDATA") {
        let la = PathBuf::from(la);
        v.push(
            la.join("Android")
                .join("Sdk")
                .join("platform-tools")
                .join(exe),
        );
        // winget 装的 platform-tools 在 Links 下放链接;Mullion 若在安装前启动,PATH 里没有它。
        v.push(la.join("Microsoft").join("WinGet").join("Links").join(exe));
    }
    // 只信绝对路径:PATH 里的空串 / 相对项会让 `adb.exe` 从当前目录里被执行。
    v.retain(|p| p.is_absolute());
    v
}

/// 找 adb:`candidates` 取第一个存在的文件,再扫 winget 的 Packages 目录。
pub fn find_adb() -> Option<PathBuf> {
    let path = std::env::var_os("PATH");
    let env = |k: &str| std::env::var_os(k);
    let mut all = candidates(path.as_deref(), env);
    if let Some(la) = env("LOCALAPPDATA") {
        let pk = PathBuf::from(la)
            .join("Microsoft")
            .join("WinGet")
            .join("Packages");
        if let Ok(rd) = std::fs::read_dir(pk) {
            for e in rd.flatten() {
                if e.file_name()
                    .to_string_lossy()
                    .starts_with("Google.PlatformTools")
                {
                    all.push(e.path().join("platform-tools").join(exe_name()));
                }
            }
        }
    }
    all.into_iter().find(|p| p.is_file())
}

/// F405:adb server 的日志(`start-server` 失败的真实原因只写在这里)。
/// Windows 是 `%TEMP%\adb.log`;其它平台文件名带 uid,不查。
fn server_log_path() -> Option<PathBuf> {
    cfg!(windows).then(|| std::env::temp_dir().join("adb.log"))
}

/// F405:从 adb.log 取最后一次启动(最后一个 `--- adb starting` 之后)的致命行正文。
/// 只看最后一段:旧段的失败不能冒充本次原因。
pub fn start_failure_reason(log: &str) -> Option<String> {
    let seg = log.rfind("--- adb starting").map_or(log, |i| &log[i..]);
    seg.lines().rev().find_map(|line| {
        // 日期 时间 pid tid 级别 标签 : 正文
        let mut it = line.split_whitespace();
        (it.nth(4) == Some("F")).then_some(())?;
        let (_, msg) = line.split_once(" : ")?;
        let msg = msg.trim();
        // 去掉 `main.cpp:168 ` 这类源码位置前缀
        let msg = match msg.split_once(' ') {
            Some((loc, rest)) if loc.contains(".cpp:") => rest,
            _ => msg,
        };
        Some(msg.to_string())
    })
}

/// F405:`start-server` 后仍连不上时给用户的话。
pub fn start_failed_text(reason: Option<&str>) -> String {
    let Some(r) = reason else {
        return NOT_RUNNING.to_string();
    };
    let mut s = format!("本机 adb 启动失败:{r}");
    if r.contains("(10013)") {
        s.push_str("。5037 端口无权绑定(常见于被其他账户的进程占用),请在管理员 PowerShell 里运行一次 adb start-server 后重试");
    }
    s
}

/// 保证本机 adb server 在跑:已在跑直接返回;否则找 adb 并 `start-server`。
pub async fn ensure_server() -> Result<(), String> {
    if query(SERVER).await.is_ok() {
        return Ok(());
    }
    let adb = find_adb().ok_or_else(|| NOT_FOUND.to_string())?;
    let run = tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new(adb);
        cmd.arg("start-server")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW:不闪黑窗
            cmd.creation_flags(0x0800_0000);
        }
        cmd.status()
    });
    match tokio::time::timeout(Duration::from_secs(10), run).await {
        Err(_) => return Err("启动本机 adb 超时".to_string()),
        Ok(Err(e)) => return Err(format!("启动本机 adb 失败:{e}")),
        Ok(Ok(Err(e))) => return Err(format!("启动本机 adb 失败:{e}")),
        Ok(Ok(Ok(_))) => {}
    }
    if query(SERVER).await.is_ok() {
        return Ok(());
    }
    let log = server_log_path()
        .and_then(|p| std::fs::read(p).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned());
    Err(start_failed_text(
        log.as_deref().and_then(start_failure_reason).as_deref(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_entries_come_first_then_sdk_env_then_localappdata() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let path = OsString::from(format!("/p1{sep}/p2"));
        let env = |k: &str| match k {
            "ANDROID_HOME" => Some(OsString::from("/sdk")),
            "LOCALAPPDATA" => Some(OsString::from("/la")),
            _ => None,
        };
        let got = candidates(Some(&path), env);
        let exe = exe_name();
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(got[0], p("/p1").join(exe));
        assert_eq!(got[1], p("/p2").join(exe));
        assert_eq!(got[2], p("/sdk").join("platform-tools").join(exe));
        assert!(got.contains(
            &p("/la")
                .join("Microsoft")
                .join("WinGet")
                .join("Links")
                .join(exe)
        ));
        assert!(
            got.iter().position(|x| x.starts_with("/sdk"))
                < got.iter().position(|x| x.starts_with("/la"))
        );
    }

    #[test]
    fn relative_and_empty_candidates_are_dropped() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let abs = if cfg!(windows) { "C:\\p1" } else { "/p1" };
        let path = OsString::from(format!("{sep}rel{sep}{abs}{sep}."));
        let env = |k: &str| (k == "ANDROID_HOME").then(|| OsString::from("sdk"));
        let got = candidates(Some(&path), env);
        assert_eq!(got, vec![PathBuf::from(abs).join(exe_name())]);
    }

    /// 假 server 灌数据且不关连接:读取必须按上限截断,而不是读到超时。
    #[tokio::test]
    async fn query_caps_how_much_it_reads() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let _ = c.write_all(&vec![b'x'; 256 * 1024]).await;
            tokio::time::sleep(Duration::from_secs(10)).await;
        });
        let t = std::time::Instant::now();
        let r = query(addr).await;
        assert!(t.elapsed() < Duration::from_secs(2), "没按上限截断");
        assert!(!r.unwrap_err().contains("超时"));
    }

    #[tokio::test]
    async fn query_reads_the_device_list_from_a_server() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let mut b = [0u8; 64];
            let _ = c.read(&mut b).await;
            let body = "X device model:P50\n";
            // 真 server 会把 OKAY 与长度+正文分两次写,这里照样分两次
            let _ = c.write_all(b"OKAY").await;
            let _ = c.flush().await;
            tokio::time::sleep(Duration::from_millis(20)).await;
            let _ = c
                .write_all(format!("{:04x}{body}", body.len()).as_bytes())
                .await;
        });
        assert_eq!(query(addr).await, Ok(DeviceStatus::Connected("P50".into())));
    }

    /// F405:只认最后一次启动那段的致命行;旧段的失败不能冒充本次原因。
    #[test]
    fn the_start_failure_reason_comes_from_the_last_start_only() {
        let log = "\
12-10 11:29:17.859  7592 17592 F adb     : main.cpp:168 could not install *smartsocket* listener: cannot bind to 127.0.0.1:5037: 旧的 (10013)
--- adb starting (pid 20692) ---
12-10 11:43:02.195 20692 19616 I adb     : main.cpp:65 Android Debug Bridge version 1.0.41
12-10 11:43:02.762 20692 19616 F adb     : main.cpp:168 could not install *smartsocket* listener: cannot bind to 127.0.0.1:5037: 访问被拒 (10013)
";
        let r = start_failure_reason(log).unwrap();
        assert_eq!(
            r,
            "could not install *smartsocket* listener: cannot bind to 127.0.0.1:5037: 访问被拒 (10013)"
        );
        // 最后一段没有致命行(启动成功或还在写)= 不给原因
        let ok = format!(
            "{log}--- adb starting (pid 1) ---\n12-10 11:50:00.152 1 2 I adb     : main.cpp:65 x\n"
        );
        assert_eq!(start_failure_reason(&ok), None);
    }

    #[test]
    fn a_failed_start_names_the_reason_and_hints_at_10013() {
        let e = start_failed_text(Some("cannot bind to 127.0.0.1:5037: x (10013)"));
        assert!(e.starts_with("本机 adb 启动失败:cannot bind"), "{e}");
        assert!(e.contains("管理员"), "10013 须给出处理办法:{e}");
        let e = start_failed_text(Some("something else"));
        assert!(!e.contains("管理员"), "{e}");
        assert_eq!(start_failed_text(None), NOT_RUNNING);
    }

    #[tokio::test]
    async fn query_without_a_server_says_adb_is_not_running() {
        let addr = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        assert!(query(addr).await.unwrap_err().contains("adb 未运行"));
    }

    /// 本机真 server 核对(需 adb server 在跑):`-- --ignored --nocapture`。
    #[tokio::test]
    #[ignore]
    async fn real_local_adb_server() {
        let r = query(SERVER).await;
        println!("real adb server: {r:?}");
        assert!(r.is_ok(), "{r:?}");
    }
}
