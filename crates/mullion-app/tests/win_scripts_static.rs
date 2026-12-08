//! 守护:Windows 侧装配脚本的静态形态(F402)。
//!
//! 本机没有 PowerShell,脚本无法解析或运行,只能对文本做静态断言;**这些断言不等于脚本能跑**,
//! 改造后的 `win-setup.ps1` / `win-teardown.ps1` 必须进 Release 人工验收。
//!
//! 切片纪律(见记忆「源码切片守护的静默失效面」):
//! - 先剥注释再切片,否则注释里写着的关键词会把白名单判据喂成假绿、把黑名单判据喂成假红;
//! - 花括号配对跳过字符串字面量(脚本里有 `'{8}'` 这种正则);
//! - 锚点必须在剥过注释的代码里**恰好出现一次**,否则切到哪一段说不清。

const SETUP: &str = include_str!("../../../scripts/win-exec/win-setup.ps1");
const TEARDOWN: &str = include_str!("../../../scripts/win-exec/win-teardown.ps1");
const SETUP_BYTES: &[u8] = include_bytes!("../../../scripts/win-exec/win-setup.ps1");
const TEARDOWN_BYTES: &[u8] = include_bytes!("../../../scripts/win-exec/win-teardown.ps1");

/// 剥掉 PowerShell 注释(`#` 到行尾、`<# … #>`),保留字符串字面量原样。
/// 只认本项目脚本用得到的语法:单引号串(`''` 转义自然成对)、双引号串(反引号转义)。
fn strip_comments(src: &str) -> String {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut out = String::with_capacity(src.len());
    let mut it = src.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\'' => {
                out.push(c);
                for d in it.by_ref() {
                    out.push(d);
                    if d == '\'' {
                        break;
                    }
                }
            }
            '"' => {
                out.push(c);
                while let Some(d) = it.next() {
                    out.push(d);
                    if d == '`' {
                        if let Some(e) = it.next() {
                            out.push(e);
                        }
                    } else if d == '"' {
                        break;
                    }
                }
            }
            '<' if it.peek() == Some(&'#') => {
                it.next();
                let mut prev = ' ';
                for d in it.by_ref() {
                    if prev == '#' && d == '>' {
                        break;
                    }
                    prev = d;
                }
            }
            '#' => {
                for d in it.by_ref() {
                    if d == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// 字符串字面量之外的括号逐个配对;返回从 `start`(须是开括号)到与之配对的闭括号(含)的切片。
fn matched(code: &str, start: usize) -> &str {
    let b = code.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut i = start;
    while i < b.len() {
        match b[i] {
            b'\'' => {
                i += 1;
                while i < b.len() && b[i] != b'\'' {
                    i += 1;
                }
            }
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'`' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            o @ (b'{' | b'(' | b'[') => stack.push(o),
            c @ (b'}' | b')' | b']') => {
                let want = match c {
                    b'}' => b'{',
                    b')' => b'(',
                    _ => b'[',
                };
                assert_eq!(stack.pop(), Some(want), "括号不配对,位置 {i}");
                if stack.is_empty() {
                    return &code[start..=i];
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("从 {start} 起的括号到文件尾都没闭合");
}

/// 锚点(须在剥注释后的代码里唯一)之后第一个 `{` 起的整块。
fn block_after<'a>(code: &'a str, anchor: &str) -> &'a str {
    assert_eq!(
        code.matches(anchor).count(),
        1,
        "锚点 {anchor:?} 须恰好出现一次"
    );
    let at = code.find(anchor).unwrap() + anchor.len();
    // 锚点自带开括号(如 `try {`、`param(`)就从它切,否则取锚点后第一个 `{`
    let open = if anchor.ends_with(['{', '(']) {
        at - 1
    } else {
        at + code[at..].find('{').expect("锚点后没有 {")
    };
    matched(code, open)
}

/// `slice`(须是 `code` 的子切片)之后的剩余代码。按地址算,不用 `find`,免得撞上同文的更早一段。
fn rest_after<'a>(code: &'a str, slice: &str) -> &'a str {
    let end = slice.as_ptr() as usize - code.as_ptr() as usize + slice.len();
    &code[end..]
}

/// `rest` 去掉前导空白后须以关键字 `kw` 开头(用于 `else`/`catch` 这种紧随前一块的分支),
/// 返回其后第一个 `{` 起的整块。
fn next_block<'a>(rest: &'a str, kw: &str) -> &'a str {
    let rest = rest.trim_start();
    assert!(rest.starts_with(kw), "期望紧接 {kw:?},实为: {:.60}", rest);
    matched(rest, rest.find('{').expect("关键字后没有 {"))
}

/// 整份代码的括号在字面量之外配平(本机唯一能做的语法粗检)。
fn assert_balanced(code: &str, name: &str) {
    let wrapped = format!("{{{code}}}");
    assert_eq!(
        matched(&wrapped, 0).len(),
        wrapped.len(),
        "{name} 括号不配平"
    );
}

#[test]
fn both_scripts_keep_the_utf8_bom_that_windows_powershell_needs_for_chinese() {
    assert!(
        SETUP_BYTES.starts_with(&[0xEF, 0xBB, 0xBF]),
        "win-setup.ps1 丢了 BOM"
    );
    assert!(
        TEARDOWN_BYTES.starts_with(&[0xEF, 0xBB, 0xBF]),
        "win-teardown.ps1 丢了 BOM"
    );
}

#[test]
fn both_scripts_have_balanced_brackets_outside_string_literals() {
    assert_balanced(&strip_comments(SETUP), "win-setup.ps1");
    assert_balanced(&strip_comments(TEARDOWN), "win-teardown.ps1");
}

#[test]
fn setup_takes_node_tag_grant_sid_and_authorize_only_without_mandatory() {
    let code = strip_comments(SETUP);
    let param = block_after(&code, "param(");
    for p in ["$PubKey", "$NodeTag", "$GrantSid", "[switch]$AuthorizeOnly"] {
        assert!(param.contains(p), "param 块缺 {p}: {param}");
    }
    // -EncodedCommand 路径下参数由 Rust 侧包装调用传入,Mandatory 会在缺参时弹交互提示
    assert!(!param.contains("Mandatory"), "{param}");
    assert!(code.contains("if (-not $PubKey) { throw"));
    // 标记每节点一个;NodeTag 空(手工旧用法)退回旧标记
    assert!(code.contains("\"mullion-win:$NodeTag\""));
    assert!(code.contains("'mullion-win'"));
}

#[test]
fn setup_revalidates_node_tag_and_grant_sid_with_the_rust_side_rules() {
    let code = strip_comments(SETUP);
    // 区分大小写(-cnotmatch)、整串(\z,.NET 的 $ 会放过结尾换行)、只认 ASCII 数字
    assert!(code.contains("$NodeTag -cnotmatch '^[0-9a-f]{8}\\z'"));
    assert!(code.contains("$GrantSid -cnotmatch '^S-1-[0-9]+(-[0-9]+)+\\z'"));
}

#[test]
fn console_user_heuristic_runs_only_without_grant_sid() {
    let code = strip_comments(SETUP);
    let manual = block_after(&code, "if (-not $GrantSid)");
    assert_eq!(
        code.matches("Get-CimInstance Win32_ComputerSystem").count(),
        1
    );
    assert!(
        manual.contains("Get-CimInstance Win32_ComputerSystem"),
        "{manual}"
    );
    // 有 GrantSid:当前身份必须就是它,否则 throw(后面写的是本提权账户的 USERPROFILE)
    let mismatch = block_after(&code, "elseif ($meSid -ne $GrantSid)");
    assert!(mismatch.contains("throw"), "{mismatch}");
    // ACE 授给的是 GrantSid(手工路径退回当前身份)
    let ace_sid = block_after(&code, "if ($GrantSid) { $sid = $GrantSid } else");
    assert!(ace_sid.contains("$sid = $meSid"), "{ace_sid}");
}

#[test]
fn authorize_only_path_never_touches_service_config_or_sddl() {
    let code = strip_comments(SETUP);
    let only = block_after(&code, "if ($AuthorizeOnly)");
    let register = block_after(&code, "function Register-NodeKey");
    // 全量路径 = 紧随 AuthorizeOnly 块的 else 块
    let after = rest_after(&code, only);
    let full = next_block(after, "else");
    for dangerous in [
        "Add-WindowsCapability",
        "sc.exe sdset",
        "Set-Content -Path $cfg",
    ] {
        assert!(
            !only.contains(dangerous),
            "AuthorizeOnly 分支含 {dangerous}"
        );
        assert!(!register.contains(dangerous), "公钥登记函数含 {dangerous}");
        assert!(
            full.contains(dangerous),
            "全量路径缺 {dangerous}(判据会恒绿)"
        );
    }
    // AuthorizeOnly 要求 sshd 服务已存在,然后只做公钥登记
    assert!(only.contains("Get-Service sshd"), "{only}");
    assert!(only.contains("throw"), "{only}");
    assert!(only.contains("Register-NodeKey"), "{only}");
    assert!(full.contains("Register-NodeKey"), "{full}");
    assert!(register.contains("icacls $adminKeys"), "{register}");
}

/// 主机公钥文件由 sshd(SYSTEM)生成,ACL 只有 SYSTEM/Administrators,普通权限的 Mullion 读它
/// 得错误 5(0.1.153 实报)。两条提权路径都得给当前用户加只读,否则一键开启永远卡在读公钥。
#[test]
fn both_setup_paths_let_the_unelevated_user_read_the_host_pub() {
    let code = strip_comments(SETUP);
    let grant = block_after(&code, "function Grant-HostPubRead");
    assert!(grant.contains(r"'ssh\ssh_host_ed25519_key.pub'"), "{grant}");
    // 只读、只给当前身份(上面已确认它就是 GrantSid);失败要 throw,不能静默留给 Mullion 再撞错误 5
    assert!(grant.contains("/grant \"*${meSid}:R\""), "{grant}");
    assert!(grant.contains("$LASTEXITCODE -ne 0) { throw"), "{grant}");
    assert_eq!(
        code.matches("/grant \"*").count(),
        1,
        "只许这一处按 SID 授权"
    );
    let only = block_after(&code, "if ($AuthorizeOnly)");
    let full = next_block(rest_after(&code, only), "else");
    assert!(only.contains("Grant-HostPubRead"), "{only}");
    // 全量路径:必须排在最后一次启停之后(那时主机密钥才保证已生成)
    let last_stop = full
        .rfind("Stop-Service sshd")
        .expect("全量路径没有 Stop-Service");
    let at = full
        .find("Grant-HostPubRead")
        .expect("全量路径没调 Grant-HostPubRead");
    assert!(at > last_stop, "授权排在了主机密钥生成之前");
}

#[test]
fn teardown_takes_the_host_pub_read_grant_back() {
    let code = strip_comments(TEARDOWN);
    assert!(code.contains(r"'ssh\ssh_host_ed25519_key.pub'"));
    assert!(code.contains("icacls $hostPub /remove"));
}

#[test]
fn key_registration_replaces_only_lines_with_the_same_marker() {
    let code = strip_comments(SETUP);
    let register = block_after(&code, "function Register-NodeKey");
    assert!(register.contains("-notlike \"* $Marker\""), "{register}");
    // 旧实现「已有同一把公钥就跳过」会让同节点重装时旧标记行永远留着
    assert!(!register.contains("[regex]::Escape"), "{register}");
}

#[test]
fn setup_failure_pauses_and_exits_nonzero_success_exits_zero() {
    let code = strip_comments(SETUP);
    let body = block_after(&code, "try {");
    let after = rest_after(&code, body);
    let catch = next_block(after, "catch");
    assert!(catch.contains("Read-Host '按回车关闭'"), "{catch}");
    assert!(catch.contains("exit 1"), "{catch}");
    let tail = rest_after(after, catch);
    assert_eq!(tail.trim(), "exit 0");
}

#[test]
fn teardown_removes_every_node_marker_not_just_the_legacy_one() {
    let code = strip_comments(TEARDOWN);
    assert!(code.contains("Where-Object { $_ -notmatch ' mullion-win(:\\S+)?$' }"));
    assert!(!code.contains(" $Marker$"));
}
