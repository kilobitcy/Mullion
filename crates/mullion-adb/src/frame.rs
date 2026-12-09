//! adb 请求帧:4 位十六进制长度(ASCII)+ 请求体。

/// 请求体上限。adb 自己的请求都很短(最长的是 shell 命令行);超过即判格式坏,
/// 不缓存无限长的垃圾。注意 4 位十六进制最大 0xffff,上限必须小于它才有意义。
pub(crate) const MAX_BODY: usize = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// 字节不够一帧,等下次 feed。
    Need,
    /// 开头一帧完整,占 `len` 字节(含 4 位长度头)。
    Frame { len: usize },
    /// 长度头不是 4 位十六进制,或超上限。
    Bad,
}

pub(crate) fn next(buf: &[u8]) -> Next {
    let Some(head) = buf.get(..4) else {
        return Next::Need;
    };
    if !head.iter().all(u8::is_ascii_hexdigit) {
        return Next::Bad;
    }
    // 4 位全是十六进制数字,一定解析得了。
    let body = usize::from_str_radix(std::str::from_utf8(head).unwrap(), 16).unwrap();
    if body > MAX_BODY {
        return Next::Bad;
    }
    if buf.len() < 4 + body {
        Next::Need
    } else {
        Next::Frame { len: 4 + body }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_four_header_bytes_before_deciding() {
        assert_eq!(next(b""), Next::Need);
        assert_eq!(next(b"000"), Next::Need);
    }

    #[test]
    fn a_complete_frame_reports_header_plus_body() {
        assert_eq!(next(b"000chost:version"), Next::Frame { len: 16 });
        assert_eq!(next(b"000chost:versionEXTRA"), Next::Frame { len: 16 });
        assert_eq!(next(b"000chost:vers"), Next::Need);
    }

    #[test]
    fn header_accepts_both_hex_cases() {
        assert_eq!(next(b"000Ahost:kill+").unwrap_len(), 14);
        assert_eq!(next(b"000ahost:kill+").unwrap_len(), 14);
    }

    #[test]
    fn a_non_hex_header_is_bad_even_if_rust_would_parse_it() {
        // from_str_radix 接受前导 '+',这里必须拒。
        assert_eq!(next(b"+00ahello"), Next::Bad);
        assert_eq!(next(b"zzzzhello"), Next::Bad);
    }

    #[test]
    fn an_oversized_body_is_bad_without_waiting_for_it() {
        assert_eq!(next(b"ffff"), Next::Bad);
    }

    impl Next {
        fn unwrap_len(self) -> usize {
            match self {
                Next::Frame { len } => len,
                other => panic!("{other:?}"),
            }
        }
    }
}
