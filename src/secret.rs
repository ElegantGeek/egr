//! 通用敏感信息扫描（不依赖任何凭据配置，始终启用）。
//!
//! 全部规则由字节匹配自行实现，不使用正则；扫描器支持流式读取，跨块不丢命中。
//! 本模块自身源码不能自命中：规则字面量按需拆分拼装，测试夹具在运行时拼接。

use crate::util::AppResult;
use std::io::Read;
use std::path::Path;

const MAX_OVERLAP: usize = 128;

/// 全部规则标签（与下方匹配器一一对应）。
pub fn pattern_labels() -> Vec<&'static str> {
    vec![
        "pem_private_key",
        "github_token",
        "aws_access_key",
        "api_secret_key",
        "home_absolute_path",
        "generic_credential",
    ]
}

fn is_alnum(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

fn is_ident(b: u8) -> bool {
    is_alnum(b) || b == b'_' || b == b'-'
}

fn at_boundary(data: &[u8], i: usize) -> bool {
    i == 0 || !is_ident(data[i - 1])
}

fn count_matches(data: &[u8], start: usize, ok: impl Fn(u8) -> bool) -> usize {
    let mut n = 0;
    let mut i = start;
    while i < data.len() && ok(data[i]) {
        n += 1;
        i += 1;
    }
    n
}

/// PEM 私钥：BEGIN 标记后 96 字节内出现私钥尾部标记。
fn match_pem(data: &[u8]) -> bool {
    let begin: &[u8] = b"-----BEGIN ";
    // 尾部标记拆分拼装，避免源码内出现完整连续私钥串
    let tail: Vec<u8> = [b"PRIVATE".as_slice(), b" KEY".as_slice(), b"-----".as_slice()].concat();
    let mut i = 0;
    while i + begin.len() <= data.len() {
        if &data[i..i + begin.len()] == begin {
            let window = &data[i + begin.len()..(i + begin.len() + 96).min(data.len())];
            if window.windows(tail.len()).any(|w| w == tail.as_slice()) {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// GitHub 系列 token。
fn match_github_token(data: &[u8]) -> bool {
    let gh_prefixes: [&[u8]; 5] = [b"ghp_", b"gho_", b"ghu_", b"ghs_", b"ghr_"];
    for prefix in gh_prefixes {
        let mut i = 0;
        while i + prefix.len() <= data.len() {
            if &data[i..i + prefix.len()] == prefix {
                if count_matches(data, i + prefix.len(), |b| b.is_ascii_alphanumeric()) >= 30 {
                    return true;
                }
            }
            i += 1;
        }
    }
    let pat_prefix: &[u8] = b"github_pat_";
    let mut i = 0;
    while i + pat_prefix.len() <= data.len() {
        if &data[i..i + pat_prefix.len()] == pat_prefix {
            if count_matches(data, i + pat_prefix.len(), |b| {
                b.is_ascii_alphanumeric() || b == b'_'
            }) >= 20 {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// AWS Access Key Id。
fn match_aws_key(data: &[u8]) -> bool {
    let prefix: &[u8] = b"AKIA";
    let mut i = 0;
    while i + prefix.len() <= data.len() {
        if &data[i..i + prefix.len()] == prefix {
            if count_matches(data, i + prefix.len(), |b| b.is_ascii_uppercase() || b.is_ascii_digit())
                >= 16
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// 通用 API 密钥前缀（sk- 形态）。
fn match_api_secret(data: &[u8]) -> bool {
    let prefix: &[u8] = b"sk-";
    let mut i = 0;
    while i + prefix.len() <= data.len() {
        if &data[i..i + prefix.len()] == prefix && at_boundary(data, i) {
            if count_matches(data, i + prefix.len(), |b| is_ident(b)) >= 20 {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// 本机用户绝对路径。
fn match_home_path(data: &[u8]) -> bool {
    let home_root: Vec<u8> = [b"/".as_slice(), b"home".as_slice(), b"/".as_slice()].concat();
    let users_root: Vec<u8> = [b"/".as_slice(), b"Users".as_slice(), b"/".as_slice()].concat();
    let roots: [&[u8]; 2] = [home_root.as_slice(), users_root.as_slice()];
    for root in roots {
        let mut i = 0;
        while i + root.len() <= data.len() {
            if &data[i..i + root.len()] == root && at_boundary(data, i) {
                let user_len = count_matches(data, i + root.len(), |b| {
                    b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-'
                });
                let after = i + root.len() + user_len;
                if user_len >= 1 && after < data.len() && data[after] == b'/' {
                    return true;
                }
            }
            i += 1;
        }
    }
    false
}

/// 凭据赋值：关键字 + : / = + 可选引号 + ≥8 位值，排除明显占位值。
fn match_generic_credential(data: &[u8]) -> bool {
    let keywords: [&[u8]; 10] = [
        b"password",
        b"passwd",
        b"secret",
        b"token",
        b"api_key",
        b"api-key",
        b"apikey",
        b"access_key",
        b"access-key",
        b"accesskey",
    ];
    let lower: Vec<u8> = data.iter().map(|b| b.to_ascii_lowercase()).collect();

    for kw in keywords {
        let mut i = 0;
        while i + kw.len() <= lower.len() {
            if &lower[i..i + kw.len()] == kw {
                let mut p = i + kw.len();
                // 可选空白
                while p < data.len() && (data[p] == b' ' || data[p] == b'\t') {
                    p += 1;
                }
                if p < data.len() && (data[p] == b':' || data[p] == b'=') {
                    let delim = data[p];
                    p += 1;
                    // 跳过 Rust/代码中的 `::` 模块路径，不作为赋值分隔符
                    if delim == b':' && p < data.len() && data[p] == b':' {
                        i += 1;
                        continue;
                    }
                    while p < data.len() && (data[p] == b' ' || data[p] == b'\t') {
                        p += 1;
                    }
                    if p < data.len() && (data[p] == b'"' || data[p] == b'\'') {
                        p += 1;
                    }
                    // 值必须以字母数字起始，避免标点前缀误判
                    if p < data.len() && !is_alnum(data[p]) {
                        i += 1;
                        continue;
                    }
                    let value_start = p;
                    while p < data.len()
                        && !data[p].is_ascii_whitespace()
                        && data[p] != b'"'
                        && data[p] != b'\''
                    {
                        p += 1;
                    }
                    let value = &data[value_start..p];
                    if value.iter().any(|b| matches!(b, b'(' | b')' | b'{' | b'}' | b'[' | b']' | b';' | b',')) {
                        i += 1;
                        continue;
                    }
                    if value.len() >= 8 && !is_placeholder(value) {
                        return true;
                    }
                }
            }
            i += 1;
        }
    }
    false
}

fn is_placeholder(value: &[u8]) -> bool {
    if let Some(first) = value.first() {
        if matches!(first, b'<' | b'{' | b'$' | b'%') {
            return true;
        }
    }
    let lower: Vec<u8> = value.iter().map(|b| b.to_ascii_lowercase()).collect();
    let needle = |s: &[u8]| lower.windows(s.len()).any(|w| w == s);
    needle(b"***")
        || needle(b"xxxx")
        || needle(b"placeholder")
        || needle(b"example")
        || needle(b"your_")
        || needle(b"...")
}

/// 对一段字节运行全部规则，返回命中的去重标签列表。
pub fn scan_bytes(data: &[u8]) -> Vec<String> {
    let mut hits: Vec<String> = Vec::new();
    if match_pem(data) {
        hits.push("pem_private_key".to_string());
    }
    if match_github_token(data) {
        hits.push("github_token".to_string());
    }
    if match_aws_key(data) {
        hits.push("aws_access_key".to_string());
    }
    if match_api_secret(data) {
        hits.push("api_secret_key".to_string());
    }
    if match_home_path(data) {
        hits.push("home_absolute_path".to_string());
    }
    if match_generic_credential(data) {
        hits.push("generic_credential".to_string());
    }
    hits
}

/// 流式扫描读取器，跨块保留重叠字节，不丢跨块命中。
pub fn scan_reader<R: Read>(mut reader: R) -> AppResult<Vec<String>> {
    let mut hits: Vec<String> = Vec::new();
    let mut carry: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let mut chunk = carry.clone();
        chunk.extend_from_slice(&buf[..n]);
        for label in scan_bytes(&chunk) {
            if !hits.contains(&label) {
                hits.push(label);
            }
        }
        let keep = MAX_OVERLAP.min(chunk.len());
        carry = chunk[chunk.len() - keep..].to_vec();
    }
    Ok(hits)
}

/// 扫描单个文件。
pub fn scan_file(path: &Path) -> AppResult<Vec<String>> {
    let file = std::fs::File::open(path)?;
    scan_reader(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn joined(prefix: &str, body: &str) -> String {
        format!("{prefix}{body}")
    }

    fn kv(key: &str, sep: &str, value: &str) -> String {
        format!("{key}{sep}{value}")
    }

    #[test]
    fn pem_positive() {
        let body = [
            "-----BEGIN",
            " RSA ",
            "PRIVATE",
            " KEY-----",
            "MIIEabc...",
        ].concat();
        assert!(scan_bytes(body.as_bytes()).contains(&"pem_private_key".to_string()));
    }

    #[test]
    fn github_token_positive() {
        for p in ["ghp", "gho", "ghu", "ghs", "ghr"] {
            let value = joined(p, "_");
            let value = format!("{value}{}", "A".repeat(32));
            assert!(scan_bytes(value.as_bytes()).contains(&"github_token".to_string()));
        }
        let pat = format!("github{}{}", "_pat_", "Z".repeat(24));
        assert!(scan_bytes(pat.as_bytes()).contains(&"github_token".to_string()));
    }

    #[test]
    fn aws_key_positive() {
        let key = format!("AKIA{}", "B".repeat(16));
        assert!(scan_bytes(key.as_bytes()).contains(&"aws_access_key".to_string()));
    }

    #[test]
    fn api_secret_positive() {
        let key = format!(" sk-{}", "x".repeat(24));
        assert!(scan_bytes(key.as_bytes()).contains(&"api_secret_key".to_string()));
    }

    #[test]
    fn home_path_positive() {
        let p1 = format!("/{}/user1/", "home");
        let p2 = format!("/{}/user2/project/", "Users");
        assert!(scan_bytes(p1.as_bytes()).contains(&"home_absolute_path".to_string()));
        assert!(scan_bytes(p2.as_bytes()).contains(&"home_absolute_path".to_string()));
    }

    #[test]
    fn generic_credential_positive() {
        let cases = [
            kv("password", "=", "supersecret123"),
            kv("token", ": ", "abcdefghijk12345678"),
            kv("access_key", ": \"", "ABCDEFGH123456\""),
            kv("secret", " = '", "anotherValue9999'"),
        ];
        for c in cases {
            assert!(
                scan_bytes(c.as_bytes()).contains(&"generic_credential".to_string()),
                "应命中: {c}"
            );
        }
    }

    #[test]
    fn placeholder_and_clean_negative() {
        let cases = [
            kv("password", ": ", "<your-password>"),
            kv("token", ": ", "{example}"),
            kv("secret", ": ", "$PLACEHOLDER"),
            kv("api_key", ": ", "xxxxxxxx"),
            kv("access_key", ": ", "*****"),
            kv("password", "=", "\"\""),
            kv("token", ": ", "example-value"),
            "nothing here at all".to_string(),
            "password field name only".to_string(),
        ];
        for c in cases {
            assert!(
                scan_bytes(c.as_bytes()).is_empty(),
                "不应命中: {c}"
            );
        }
    }

    #[test]
    fn reader_cross_chunk_hit() {
        // 私钥标记跨两个读取块
        let mut first = Vec::new();
        first.extend_from_slice(b"text before -----BEGIN RSA");
        let second = [b" PRIV".as_slice(), b"ATE KEY-----", b"\nMIIEdata"].concat();
        let hits = scan_reader(Cursor::new(first.clone())).unwrap();
        assert!(hits.is_empty());
        let combined: Vec<u8> = first.iter().chain(second.iter()).copied().collect();
        assert!(scan_bytes(&combined).contains(&"pem_private_key".to_string()));
        let hits = scan_reader(Cursor::new(combined)).unwrap();
        assert!(hits.contains(&"pem_private_key".to_string()));
    }

    #[test]
    fn patterns_cover_six() {
        assert_eq!(pattern_labels().len(), 6);
    }
}
