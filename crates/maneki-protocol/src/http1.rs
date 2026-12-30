//! 零 Tokio 同步受限回环 HTTP/1.1 编码与解析器（供 `sync_client` 使用）。
//!
//! 严格安全边界：
//! - 拒绝请求路径中的 CRLF/空白/控制字符，防请求走私；
//! - 限制响应头总字节数（≤ 8 KiB）与头部数量（≤ 64）；
//! - 拒绝 `Content-Length` 与 `Transfer-Encoding` 共存或冲突重复头；
//! - 显式拒绝全部 HTTP 3xx 重定向；
//! - 响应正文严格按调用方上限有界读取，超限立即中止。

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use crate::error::ProtocolError;

/// 响应头总字节数上限（8 KiB）。
pub const MAX_HTTP_HEADER_BYTES: usize = 8 * 1024;
/// 响应头最大条目数。
pub const MAX_HTTP_HEADERS: usize = 64;
/// 分块传输单行长度上限。
const MAX_CHUNK_LINE_BYTES: usize = 256;

/// 回环客户端支持的 HTTP 方法。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Delete,
}

impl HttpMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
        }
    }
}

/// 原始 HTTP 响应（所有头部键均已归一化为小写 ASCII）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// 按大小写不敏感方式读取响应头值。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }

    /// 检查响应是否声明支持某项能力头（值为 `"1"`）。
    pub fn has_capability_header(&self, name: &str) -> bool {
        self.header(name).is_some_and(|v| v.trim() == "1")
    }
}

/// 校验 HTTP 请求路径合法性（必须以 `/` 开头，禁止控制字符、CR/LF 与空白）。
pub fn validate_request_path(path: &str) -> Result<(), ProtocolError> {
    if !path.starts_with('/')
        || path.len() > 2048
        || path
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f)
    {
        return Err(ProtocolError::InvalidRequestPath(path.to_string()));
    }
    Ok(())
}

/// 校验并拦截 HTTP 3xx 重定向状态码。
pub const fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// 计算距离截止时间剩余的超时；已到期直接返回 `ProtocolError::Timeout`。
pub fn remaining_timeout(deadline: Instant) -> Result<Duration, ProtocolError> {
    let now = Instant::now();
    if now >= deadline {
        return Err(ProtocolError::Timeout);
    }
    Ok(deadline.saturating_duration_since(now))
}

/// 更新同步 `TcpStream` 的读写超时至截止时间剩余值。
pub fn apply_stream_deadline(stream: &TcpStream, deadline: Instant) -> Result<(), ProtocolError> {
    let rem = remaining_timeout(deadline)?;
    stream.set_read_timeout(Some(rem))?;
    stream.set_write_timeout(Some(rem))?;
    Ok(())
}

fn map_io_err(err: io::Error) -> ProtocolError {
    if matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    ) {
        ProtocolError::Timeout
    } else {
        ProtocolError::Io(err)
    }
}

/// 向已连接的回环 `TcpStream` 写入单条 HTTP/1.1 请求。
#[allow(clippy::too_many_arguments)]
pub fn write_http1_request(
    stream: &mut TcpStream,
    method: HttpMethod,
    path: &str,
    host_header: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&[u8]>,
    keep_alive: bool,
    deadline: Instant,
) -> Result<(), ProtocolError> {
    validate_request_path(path)?;
    apply_stream_deadline(stream, deadline)?;

    let mut head = String::with_capacity(256);
    head.push_str(method.as_str());
    head.push(' ');
    head.push_str(path);
    head.push_str(" HTTP/1.1\r\nHost: ");
    head.push_str(host_header);
    head.push_str("\r\nConnection: ");
    head.push_str(if keep_alive { "keep-alive" } else { "close" });
    head.push_str("\r\n");

    for (name, value) in extra_headers {
        if name.bytes().any(|b| b <= 0x20 || b == b':' || b == 0x7f)
            || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            return Err(ProtocolError::MalformedHttp(format!(
                "invalid outgoing header: {name}"
            )));
        }
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }

    if let Some(payload) = body {
        head.push_str("Content-Type: application/json\r\nContent-Length: ");
        head.push_str(&payload.len().to_string());
        head.push_str("\r\n");
    }
    head.push_str("\r\n");

    stream.write_all(head.as_bytes()).map_err(map_io_err)?;
    if let Some(payload) = body {
        if !payload.is_empty() {
            apply_stream_deadline(stream, deadline)?;
            stream.write_all(payload).map_err(map_io_err)?;
        }
    }
    stream.flush().map_err(map_io_err)?;
    Ok(())
}

/// 从 `TcpStream` 读取单条有界 HTTP/1.1 响应；返回响应与连接是否仍可复用（keep-alive）。
pub fn read_http1_response(
    stream: TcpStream,
    max_body_bytes: usize,
    require_keep_alive: bool,
    deadline: Instant,
) -> Result<(HttpResponse, Option<TcpStream>), ProtocolError> {
    apply_stream_deadline(&stream, deadline)?;
    let mut reader = BufReader::with_capacity(4096, stream);

    let mut header_bytes = 0usize;
    let status_line = read_crlf_line(
        &mut reader,
        MAX_HTTP_HEADER_BYTES,
        &mut header_bytes,
        deadline,
    )?;
    let (http_minor, status) = parse_status_line(&status_line)?;

    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    let mut content_length: Option<usize> = None;
    let mut header_count = 0usize;

    loop {
        let line = read_crlf_line(
            &mut reader,
            MAX_HTTP_HEADER_BYTES,
            &mut header_bytes,
            deadline,
        )?;
        if line.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_HTTP_HEADERS {
            return Err(ProtocolError::MalformedHttp(
                "too many HTTP response headers".to_string(),
            ));
        }
        let (raw_name, raw_val) = line.split_once(':').ok_or_else(|| {
            ProtocolError::MalformedHttp("missing ':' in HTTP header".to_string())
        })?;
        let name = raw_name.trim().to_ascii_lowercase();
        let val = raw_val.trim().to_string();
        if name.is_empty() {
            return Err(ProtocolError::MalformedHttp(
                "empty HTTP header name".to_string(),
            ));
        }
        if name == "content-length" {
            let parsed: usize = val.parse().map_err(|_| {
                ProtocolError::MalformedHttp("invalid Content-Length value".to_string())
            })?;
            if let Some(prev) = content_length {
                if prev != parsed {
                    return Err(ProtocolError::MalformedHttp(
                        "conflicting Content-Length headers".to_string(),
                    ));
                }
            }
            content_length = Some(parsed);
        }
        if let Some(existing) = headers.get_mut(&name) {
            existing.push_str(", ");
            existing.push_str(&val);
        } else {
            headers.insert(name, val);
        }
    }

    if is_redirect_status(status) {
        return Err(ProtocolError::RedirectRejected(status));
    }

    let is_chunked = match headers.get("transfer-encoding") {
        None => false,
        Some(te) => {
            if content_length.is_some() {
                return Err(ProtocolError::MalformedHttp(
                    "both Transfer-Encoding and Content-Length present".to_string(),
                ));
            }
            let lower = te.to_ascii_lowercase();
            if lower.split(',').map(str::trim).next_back() == Some("chunked") {
                true
            } else {
                return Err(ProtocolError::MalformedHttp(format!(
                    "unsupported Transfer-Encoding: {te}"
                )));
            }
        }
    };

    let conn_tokens: Vec<String> = headers
        .get("connection")
        .map(|v| {
            v.split(',')
                .map(|t| t.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let keep_alive = if http_minor >= 1 {
        !conn_tokens.iter().any(|t| t == "close")
    } else {
        conn_tokens.iter().any(|t| t == "keep-alive")
    };

    let body = if matches!(status, 204 | 304) || (100..200).contains(&status) {
        Vec::new()
    } else if is_chunked {
        read_chunked_body(&mut reader, max_body_bytes, deadline)?
    } else if let Some(len) = content_length {
        if len > max_body_bytes {
            return Err(ProtocolError::ResponseTooLarge {
                max: max_body_bytes,
            });
        }
        read_exact_with_deadline(&mut reader, len, deadline)?
    } else if require_keep_alive {
        return Err(ProtocolError::MalformedHttp(
            "keep-alive response missing Content-Length or chunked Transfer-Encoding".to_string(),
        ));
    } else {
        read_to_eof_bounded(&mut reader, max_body_bytes, deadline)?
    };

    if require_keep_alive {
        if !keep_alive {
            return Err(ProtocolError::ConnectionNotKeptAlive);
        }
        if !reader.buffer().is_empty() {
            return Err(ProtocolError::MalformedHttp(
                "unexpected trailing bytes after keep-alive response".to_string(),
            ));
        }
        let stream = reader.into_inner();
        Ok((
            HttpResponse {
                status,
                headers,
                body,
            },
            Some(stream),
        ))
    } else {
        Ok((
            HttpResponse {
                status,
                headers,
                body,
            },
            None,
        ))
    }
}

fn parse_status_line(line: &str) -> Result<(u8, u16), ProtocolError> {
    let mut parts = line.splitn(3, ' ');
    let version = parts
        .next()
        .ok_or_else(|| ProtocolError::MalformedHttp("empty status line".to_string()))?;
    let minor = match version {
        "HTTP/1.1" => 1,
        "HTTP/1.0" => 0,
        _ => {
            return Err(ProtocolError::MalformedHttp(format!(
                "unsupported HTTP version: {version}"
            )));
        }
    };
    let code_str = parts
        .next()
        .ok_or_else(|| ProtocolError::MalformedHttp("missing HTTP status code".to_string()))?;
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ProtocolError::MalformedHttp(format!(
            "invalid HTTP status code: {code_str}"
        )));
    }
    let status: u16 = code_str
        .parse()
        .map_err(|_| ProtocolError::MalformedHttp("invalid HTTP status code".to_string()))?;
    Ok((minor, status))
}

fn read_crlf_line(
    reader: &mut BufReader<TcpStream>,
    max_total_bytes: usize,
    total_counter: &mut usize,
    deadline: Instant,
) -> Result<String, ProtocolError> {
    let mut line = Vec::new();
    loop {
        apply_stream_deadline(reader.get_ref(), deadline)?;
        let available = reader.fill_buf().map_err(map_io_err)?;
        if available.is_empty() {
            return Err(ProtocolError::MalformedHttp(
                "unexpected EOF while reading HTTP line".to_string(),
            ));
        }
        let newline_pos = available.iter().position(|&b| b == b'\n');
        let consume_len = newline_pos.map_or(available.len(), |idx| idx + 1);
        *total_counter = total_counter.saturating_add(consume_len);
        if *total_counter > max_total_bytes {
            return Err(ProtocolError::MalformedHttp(
                "HTTP header section exceeds limit".to_string(),
            ));
        }
        line.extend_from_slice(&available[..consume_len]);
        reader.consume(consume_len);
        if newline_pos.is_some() {
            break;
        }
    }
    if line.ends_with(b"\n") {
        line.pop();
    }
    if line.ends_with(b"\r") {
        line.pop();
    }
    String::from_utf8(line)
        .map_err(|_| ProtocolError::MalformedHttp("HTTP line is not valid UTF-8".to_string()))
}

fn read_exact_with_deadline(
    reader: &mut BufReader<TcpStream>,
    len: usize,
    deadline: Instant,
) -> Result<Vec<u8>, ProtocolError> {
    let mut out = vec![0u8; len];
    let mut offset = 0usize;
    while offset < len {
        apply_stream_deadline(reader.get_ref(), deadline)?;
        let n = reader.read(&mut out[offset..]).map_err(map_io_err)?;
        if n == 0 {
            return Err(ProtocolError::MalformedHttp(
                "unexpected EOF while reading HTTP body".to_string(),
            ));
        }
        offset += n;
    }
    Ok(out)
}

fn read_to_eof_bounded(
    reader: &mut BufReader<TcpStream>,
    max_body_bytes: usize,
    deadline: Instant,
) -> Result<Vec<u8>, ProtocolError> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        apply_stream_deadline(reader.get_ref(), deadline)?;
        let n = reader.read(&mut chunk).map_err(map_io_err)?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_body_bytes {
            return Err(ProtocolError::ResponseTooLarge {
                max: max_body_bytes,
            });
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

fn read_chunked_body(
    reader: &mut BufReader<TcpStream>,
    max_body_bytes: usize,
    deadline: Instant,
) -> Result<Vec<u8>, ProtocolError> {
    let mut out = Vec::new();
    loop {
        let mut line_counter = 0usize;
        let size_line = read_crlf_line(reader, MAX_CHUNK_LINE_BYTES, &mut line_counter, deadline)?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        if size_hex.is_empty() {
            return Err(ProtocolError::MalformedHttp(
                "empty chunk size line".to_string(),
            ));
        }
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|_| ProtocolError::MalformedHttp("invalid hex chunk size".to_string()))?;
        if chunk_len == 0 {
            // 消费可选 trailer 直到空行
            let mut trailer_bytes = 0usize;
            loop {
                let trailer =
                    read_crlf_line(reader, MAX_HTTP_HEADER_BYTES, &mut trailer_bytes, deadline)?;
                if trailer.is_empty() {
                    break;
                }
            }
            break;
        }
        if out.len().saturating_add(chunk_len) > max_body_bytes {
            return Err(ProtocolError::ResponseTooLarge {
                max: max_body_bytes,
            });
        }
        let data = read_exact_with_deadline(reader, chunk_len, deadline)?;
        out.extend_from_slice(&data);
        let crlf = read_exact_with_deadline(reader, 2, deadline)?;
        if crlf != b"\r\n" {
            return Err(ProtocolError::MalformedHttp(
                "missing CRLF after chunk payload".to_string(),
            ));
        }
    }
    Ok(out)
}
