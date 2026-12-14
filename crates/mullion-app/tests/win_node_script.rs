//! 守护:节点侧 `scripts/win-exec/win` 的参数装配(F402)。
//!
//! 造临时目录放假 `ssh`/`scp`(把 argv 逐行追加进日志),`PATH` 前置它、`HOME` 指向临时目录,
//! 在本机真跑 bash 脚本。只证明「传给 ssh/scp 的 argv 对」,不证明 Windows 端真能跑。
//! bash 或假命令不可用时直接 panic,绝不静默通过。

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("建临时目录失败");
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(dir.path().join("home/.ssh")).unwrap();
        for name in ["ssh", "scp"] {
            let p = bin.join(name);
            // 每个参数一行追加进日志;首行写命令名,便于区分 ssh/scp
            fs::write(
                &p,
                format!(
                    "#!/bin/sh\necho \"CMD {name}\" >> \"$FAKE_LOG\"\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> \"$FAKE_LOG\"; done\ncat >> \"$FAKE_LOG.stdin\"\nexit 0\n"
                ),
            )
            .unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // 假命令必须真能被执行,否则后面的断言会在空日志上误判
        // 并行测试里别的线程 fork 时会短暂继承刚写完的文件句柄 → ETXTBSY,重试到句柄被释放
        let mut ok = false;
        for _ in 0..200 {
            match Command::new(bin.join("ssh"))
                .env("FAKE_LOG", dir.path().join("probe.log"))
                .status()
            {
                Ok(st) => {
                    assert!(st.success(), "假 ssh 运行失败");
                    ok = true;
                    break;
                }
                Err(e) if e.raw_os_error() == Some(26) => {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
                Err(e) => panic!("假 ssh 不可执行(/bin/sh 缺失?): {e}"),
            }
        }
        assert!(ok, "假 ssh 一直 ETXTBSY");
        let _ = fs::remove_file(dir.path().join("probe.log"));
        Env { dir }
    }
    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }
    fn log(&self) -> PathBuf {
        self.dir.path().join("fake.log")
    }
    fn script() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/win-exec/win")
    }
    fn run(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let path = format!(
            "{}:{}",
            self.dir.path().join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut c = Command::new("bash");
        c.arg(Self::script())
            .args(args)
            .env("PATH", path)
            .env("HOME", self.home())
            .env("FAKE_LOG", self.log())
            .env_remove("WIN_SSH_CONFIG")
            .env_remove("WIN_HOST");
        for (k, v) in extra_env {
            c.env(k, v);
        }
        c.output().expect("bash 不可用,无法运行 win 脚本")
    }
    /// 日志里的 argv 行(含 `CMD ssh|scp` 标记行)
    fn argv(&self) -> Vec<String> {
        fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
    fn write_cfg(&self) -> String {
        let p = self.home().join(".ssh/mullion-win.config");
        fs::write(&p, "Host win\n").unwrap();
        p.display().to_string()
    }
}

fn has_pair(argv: &[String], flag: &str, val: &str) -> bool {
    argv.windows(2).any(|w| w[0] == flag && w[1] == val)
}

#[test]
fn default_config_file_is_used_when_present() {
    let e = Env::new();
    let cfg = e.write_cfg();
    let o = e.run(&["run", "echo hi"], &[]);
    assert!(o.status.success(), "{o:?}");
    assert!(has_pair(&e.argv(), "-F", &cfg), "{:?}", e.argv());
}

#[test]
fn env_config_overrides_default_file() {
    let e = Env::new();
    e.write_cfg();
    let o = e.run(&["run", "echo hi"], &[("WIN_SSH_CONFIG", "/tmp/other.cfg")]);
    assert!(o.status.success(), "{o:?}");
    let a = e.argv();
    assert!(has_pair(&a, "-F", "/tmp/other.cfg"), "{a:?}");
    assert_eq!(a.iter().filter(|x| *x == "-F").count(), 1, "{a:?}");
}

#[test]
fn no_config_means_no_dash_f() {
    let e = Env::new();
    let o = e.run(&["run", "echo hi"], &[]);
    assert!(o.status.success(), "{o:?}");
    let a = e.argv();
    assert!(!a.iter().any(|x| x == "-F"), "{a:?}");
    assert!(!a.is_empty(), "假 ssh 没被调用: {a:?}");
}

#[test]
fn control_path_none_stays_and_run_targets_win() {
    let e = Env::new();
    let o = e.run(&["run", "echo hi"], &[]);
    assert!(o.status.success(), "{o:?}");
    let a = e.argv();
    assert_eq!(a[0], "CMD ssh", "{a:?}");
    assert!(has_pair(&a, "-o", "ControlPath=none"), "{a:?}");
    assert!(a.iter().any(|x| x == "win"), "{a:?}");

    let e = Env::new();
    let o = e.run(&["run", "echo hi"], &[("WIN_HOST", "other")]);
    assert!(o.status.success(), "{o:?}");
    assert!(e.argv().iter().any(|x| x == "other"));
}

#[test]
fn get_builds_scp_argv() {
    let e = Env::new();
    let cfg = e.write_cfg();
    let o = e.run(&["get", "/c/x.txt", "./y"], &[]);
    assert!(o.status.success(), "{o:?}");
    let a = e.argv();
    assert_eq!(a[0], "CMD scp", "{a:?}");
    assert!(has_pair(&a, "-F", &cfg), "{a:?}");
    assert!(has_pair(&a, "-o", "ControlPath=none"), "{a:?}");
    assert!(a.iter().any(|x| x == "-q"), "{a:?}");
    let n = a.len();
    assert_eq!(&a[n - 3..], ["--", "win:/c/x.txt", "./y"], "{a:?}");
}

#[test]
fn get_defaults_local_to_dot() {
    let e = Env::new();
    let o = e.run(&["get", "/c/x.txt"], &[]);
    assert!(o.status.success(), "{o:?}");
    let a = e.argv();
    let n = a.len();
    assert_eq!(&a[n - 3..], ["--", "win:/c/x.txt", "."], "{a:?}");
}

#[test]
fn put_builds_scp_argv() {
    let e = Env::new();
    let o = e.run(&["put", "./a", "/c/b"], &[("WIN_HOST", "h2")]);
    assert!(o.status.success(), "{o:?}");
    let a = e.argv();
    assert_eq!(a[0], "CMD scp", "{a:?}");
    assert!(has_pair(&a, "-o", "ControlPath=none"), "{a:?}");
    let n = a.len();
    assert_eq!(&a[n - 3..], ["--", "./a", "h2:/c/b"], "{a:?}");
}

#[test]
fn put_defaults_remote_to_home_dir() {
    let e = Env::new();
    let o = e.run(&["put", "./a"], &[]);
    assert!(o.status.success(), "{o:?}");
    let a = e.argv();
    let n = a.len();
    assert_eq!(&a[n - 3..], ["--", "./a", "win:."], "{a:?}");
}

#[test]
fn missing_required_args_exit_2_with_usage() {
    for args in [&["get"][..], &["put"][..]] {
        let e = Env::new();
        let o = e.run(args, &[]);
        assert_eq!(o.status.code(), Some(2), "{args:?} {o:?}");
        let err = String::from_utf8_lossy(&o.stderr);
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(
            format!("{out}{err}").contains("win get"),
            "{args:?} 应输出用法: {out}{err}"
        );
        assert!(e.argv().is_empty(), "缺参不该调用 scp: {:?}", e.argv());
    }
}

#[test]
fn dash_leading_paths_are_rejected() {
    for args in [
        &["get", "-x"][..],
        &["get", "/c/x", "-o"][..],
        &["put", "-x"][..],
        &["put", "./a", "-x"][..],
    ] {
        let e = Env::new();
        let o = e.run(args, &[]);
        assert_eq!(o.status.code(), Some(2), "{args:?} {o:?}");
        assert!(
            !String::from_utf8_lossy(&o.stderr).trim().is_empty(),
            "{args:?} 应在 stderr 说明原因"
        );
        assert!(e.argv().is_empty(), "{args:?} 不该调用 scp: {:?}", e.argv());
    }
}

#[test]
fn usage_lists_get_put_and_config_resolution() {
    let e = Env::new();
    let o = e.run(&[], &[]);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    let s = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(s.contains("win get"), "{s}");
    assert!(s.contains("win put"), "{s}");
    assert!(s.contains("mullion-win.config"), "{s}");
    assert!(
        s.contains("路径参数不得以 -"),
        "头注释末行必须在 usage 里: {s}"
    );
    assert!(s.contains("win run"), "老条目不得丢: {s}");
    assert!(!s.contains("set -euo"), "usage 不得越过头注释: {s}");
}

/// ssh 命令行只能是一句固定的、不含特殊字符的 `powershell ... -Command -`,脚本走 stdin:
/// Win10 的 OpenSSH 默认 shell 是 cmd.exe,把整段 PowerShell 当命令行发过去会被 cmd 解析炸掉
/// (「此时不应有 )))}catch{…」);pwsh 6/7 也会吃掉裸双引号。
#[test]
fn windows_side_command_line_is_fixed_and_script_goes_over_stdin() {
    let e = Env::new();
    let o = e.run(&["run", "echo hi"], &[]);
    assert!(o.status.success(), "{o:?}");
    let a = e.argv();
    let cmd = a.last().expect("假 ssh 没被调用");
    assert!(cmd.starts_with("powershell "), "{cmd}");
    assert!(cmd.ends_with("-Command -"), "{cmd}");
    for bad in ['"', ')', '}', '$', ';', '\''] {
        assert!(!cmd.contains(bad), "命令行含 {bad:?}: {cmd}");
    }
    let stdin = fs::read_to_string(e.dir.path().join("fake.log.stdin")).unwrap_or_default();
    assert!(
        stdin.contains("[scriptblock]::Create"),
        "脚本没走 stdin: {stdin}"
    );
}
