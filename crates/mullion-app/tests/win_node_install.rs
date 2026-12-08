//! 守护:F402 §2 第 7 步节点装配脚本(`win_node::install_script`)。
//!
//! 在临时 HOME 里真跑 `bash -s`(stdin 喂脚本),证明幂等、tmp+rename、跟随符号链接、
//! 权限与注入拒绝。bash 不可用直接 panic,绝不静默通过;只有 `ssh -G` 那条在无 ssh 时跳过。

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use mullion_app::win_link::{host_pub_fp, parse_existing_cfg, ExistingCfg};
use mullion_app::win_node::{
    install_script, InstallError, NodeInstall, CFG_REL, KNOWN_REL, WIN_REL,
};

const HOST_PUB: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINwl3vTwwSXKnMYfTFdoP9rOWW/Xer9L0mbu51wKnu4D";
const WIN_TOOL: &str = include_str!("../../../scripts/win-exec/win");

fn sample(win_user: &str) -> NodeInstall<'_> {
    NodeInstall {
        port: 2223,
        win_user,
        host_pub: HOST_PUB,
        win_tool: WIN_TOOL,
    }
}

fn run(home: &Path, script: &str, path_env: &str) -> Output {
    let mut child = Command::new("bash")
        .arg("-s")
        .env_clear()
        .env("HOME", home)
        .env("PATH", path_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("bash 不可用");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "脚本失败: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

const SYS_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

fn mode(p: &Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn home() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let h = dir.path().join("home");
    fs::create_dir(&h).unwrap();
    (dir, h)
}

#[test]
fn running_twice_is_idempotent_and_permissions_are_tight() {
    let (_d, h) = home();
    // 已有的 ~/.ssh 权限过宽:脚本须收紧,而不是靠 umask 只管新建
    fs::create_dir(h.join(".ssh")).unwrap();
    fs::set_permissions(h.join(".ssh"), fs::Permissions::from_mode(0o755)).unwrap();
    let s = install_script(&sample("chenyu")).unwrap();
    run(&h, &s, SYS_PATH);
    let cfg1 = fs::read(h.join(CFG_REL)).unwrap();
    run(&h, &s, SYS_PATH);
    assert_eq!(fs::read(h.join(CFG_REL)).unwrap(), cfg1, "第二遍改了配置");

    let known = fs::read_to_string(h.join(KNOWN_REL)).unwrap();
    assert_eq!(known.lines().count(), 1, "{known:?}");
    assert_eq!(known, format!("mullion-win {HOST_PUB}\n"));
    assert_eq!(fs::read_to_string(h.join(WIN_REL)).unwrap(), WIN_TOOL);

    assert_eq!(mode(&h.join(CFG_REL)), 0o600);
    assert_eq!(mode(&h.join(KNOWN_REL)), 0o600);
    assert_eq!(mode(&h.join(WIN_REL)), 0o755);
    assert_eq!(mode(&h.join(".ssh")), 0o700);

    // 不留临时文件
    for dir in [h.join(".ssh"), h.join(".local/bin")] {
        for e in fs::read_dir(dir).unwrap() {
            let n = e.unwrap().file_name();
            assert!(!n.to_string_lossy().contains("mullion-tmp"), "{n:?}");
        }
    }
}

#[test]
fn generated_config_round_trips_through_the_conflict_parser() {
    let (_d, h) = home();
    run(&h, &install_script(&sample("chenyu")).unwrap(), SYS_PATH);
    let cfg = fs::read_to_string(h.join(CFG_REL)).unwrap();
    assert_eq!(
        parse_existing_cfg(&cfg),
        Some(ExistingCfg {
            port: 2223,
            host_pub_fp: host_pub_fp(HOST_PUB)
        })
    );
    let hs = h.to_str().unwrap();
    assert!(cfg.contains(&format!(
        "  IdentityFile \"{hs}/.ssh/mullion-win_ed25519\"\n"
    )));
    assert!(cfg.contains(&format!("  UserKnownHostsFile \"{hs}/{KNOWN_REL}\"\n")));
}

#[test]
fn files_are_replaced_by_rename_not_written_in_place() {
    // 原地写会穿过硬链接改到另一个名字;tmp+rename 换的是目录项,旧 inode 不动
    let (_d, h) = home();
    fs::create_dir(h.join(".ssh")).unwrap();
    fs::create_dir_all(h.join(".local/bin")).unwrap();
    for rel in [CFG_REL, KNOWN_REL, WIN_REL] {
        fs::write(h.join(rel), "old\n").unwrap();
        fs::hard_link(h.join(rel), h.join(format!("{rel}.bak"))).unwrap();
    }
    run(&h, &install_script(&sample("chenyu")).unwrap(), SYS_PATH);
    for rel in [CFG_REL, KNOWN_REL, WIN_REL] {
        assert_eq!(
            fs::read_to_string(h.join(format!("{rel}.bak"))).unwrap(),
            "old\n",
            "{rel}"
        );
        assert_ne!(fs::read_to_string(h.join(rel)).unwrap(), "old\n", "{rel}");
    }
}

#[test]
fn an_existing_symlink_is_followed_and_kept() {
    let (d, h) = home();
    let real = d.path().join("dotfiles/win");
    fs::create_dir_all(real.parent().unwrap()).unwrap();
    fs::write(&real, "old\n").unwrap();
    fs::create_dir_all(h.join(".local/bin")).unwrap();
    std::os::unix::fs::symlink(&real, h.join(WIN_REL)).unwrap();

    run(&h, &install_script(&sample("chenyu")).unwrap(), SYS_PATH);

    let meta = fs::symlink_metadata(h.join(WIN_REL)).unwrap();
    assert!(meta.file_type().is_symlink(), "符号链接被替换成了普通文件");
    assert_eq!(fs::read_to_string(&real).unwrap(), WIN_TOOL);
    assert_eq!(mode(&real), 0o755);
}

#[test]
fn a_user_name_with_a_space_is_quoted_and_ssh_reads_it_whole() {
    let (_d, h) = home();
    run(&h, &install_script(&sample("John Doe")).unwrap(), SYS_PATH);
    let cfg_path = h.join(CFG_REL);
    let cfg = fs::read_to_string(&cfg_path).unwrap();
    assert!(cfg.contains("\n  User \"John Doe\"\n"), "{cfg}");

    let out = match Command::new("ssh")
        .arg("-G")
        .arg("-F")
        .arg(&cfg_path)
        .arg("win")
        .env("HOME", &h)
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            eprintln!("跳过 ssh -G 校验:本机无 ssh ({e})");
            return;
        }
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g = String::from_utf8_lossy(&out.stdout);
    assert!(g.lines().any(|l| l == "user John Doe"), "{g}");
    assert!(g.lines().any(|l| l == "port 2223"), "{g}");
    let known = format!("userknownhostsfile {}/{KNOWN_REL}", h.display());
    assert!(g.lines().any(|l| l == known), "{g}");
}

#[test]
fn injection_attempts_are_rejected_without_a_script() {
    for u in [
        "x\"\nProxyCommand evil",
        "a\"b",
        "a'b",
        "a\nb",
        "ProxyCommand=sh -c x",
        "a$b",
    ] {
        assert_eq!(
            install_script(&sample(u)),
            Err(InstallError::BadWinUser),
            "{u:?}"
        );
    }
    for hp in [
        format!("{HOST_PUB}\nProxyCommand evil"),
        format!("{HOST_PUB}\n{HOST_PUB}"),
        format!("{HOST_PUB} {HOST_PUB}"),
        format!("{HOST_PUB}'"),
        "ssh-rsa AAAA".to_string(),
    ] {
        let n = NodeInstall {
            host_pub: &hp,
            ..sample("chenyu")
        };
        assert!(
            matches!(install_script(&n), Err(InstallError::BadHostPub(_))),
            "{hp:?}"
        );
    }
    for tool in [
        format!("{WIN_TOOL}MULLION_WIN_EOF\nrm -rf ~\n"),
        "#!/bin/sh\necho x".to_string(),
        String::new(),
    ] {
        let n = NodeInstall {
            win_tool: &tool,
            ..sample("chenyu")
        };
        assert_eq!(install_script(&n), Err(InstallError::BadWinTool));
    }
    assert_eq!(
        install_script(&NodeInstall {
            port: 0,
            ..sample("chenyu")
        }),
        Err(InstallError::BadPort)
    );
}

#[test]
fn the_node_private_key_is_not_created_here() {
    let (_d, h) = home();
    run(&h, &install_script(&sample("chenyu")).unwrap(), SYS_PATH);
    assert!(!h.join(".ssh/mullion-win_ed25519").exists());
}

#[test]
fn note_path_is_printed_only_when_local_bin_is_missing_from_path() {
    let (_d, h) = home();
    let s = install_script(&sample("chenyu")).unwrap();
    let out = run(&h, &s, SYS_PATH);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "NOTE:path\n");

    let with = format!("{}/.local/bin:{SYS_PATH}", h.display());
    let out = run(&h, &s, &with);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}

#[test]
fn the_installed_win_tool_passes_bash_syntax_check() {
    let (_d, h) = home();
    run(&h, &install_script(&sample("chenyu")).unwrap(), SYS_PATH);
    let st = Command::new("bash")
        .arg("-n")
        .arg(h.join(WIN_REL))
        .status()
        .expect("bash 不可用");
    assert!(st.success());
}
