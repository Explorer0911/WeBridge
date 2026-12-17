pub(super) fn format_output(bytes: &[u8], max_bytes: usize) -> (String, bool) {
    let decoded = decode_process_output(bytes);
    let cleaned = collapse_carriage_returns(&strip_ansi(&decoded));
    clip_output(cleaned, max_bytes)
}

fn decode_process_output(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(utf8) => return utf8.to_owned(),
        Err(err) if err.error_len().is_none() => {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        Err(_) => {}
    }
    #[cfg(windows)]
    {
        use std::ptr::null_mut;
        use windows_sys::Win32::Globalization::{GetOEMCP, MultiByteToWideChar};
        if let Ok(byte_count) = i32::try_from(bytes.len()) {
            let code_page = unsafe { GetOEMCP() };
            let wide_count = unsafe {
                MultiByteToWideChar(code_page, 0, bytes.as_ptr(), byte_count, null_mut(), 0)
            };
            if wide_count > 0 {
                let mut wide = vec![0u16; wide_count as usize];
                if unsafe {
                    MultiByteToWideChar(
                        code_page,
                        0,
                        bytes.as_ptr(),
                        byte_count,
                        wide.as_mut_ptr(),
                        wide_count,
                    )
                } == wide_count
                {
                    return String::from_utf16_lossy(&wide);
                }
            }
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for nc in chars.by_ref() {
                        if ('@'..='~').contains(&nc) {
                            break;
                        }
                    }
                    continue;
                }
                Some(']') => {
                    chars.next();
                    while let Some(nc) = chars.next() {
                        if nc == '\x07' {
                            break;
                        }
                        if nc == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

fn collapse_carriage_returns(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n");
    if !normalized.contains('\r') {
        return normalized;
    }
    let trailing_newline = normalized.ends_with('\n');
    let mut kept = Vec::new();
    for line in normalized.split('\n') {
        if !line.contains('\r') {
            kept.push(line);
        } else {
            let trimmed = line.trim_end_matches('\r');
            let final_seg = trimmed.rsplit('\r').next().unwrap_or("");
            if !final_seg.trim().is_empty() {
                kept.push(final_seg);
            }
        }
    }
    let mut out = kept.join("\n");
    if trailing_newline && !out.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out
}

fn clip_output(raw: String, max_bytes: usize) -> (String, bool) {
    if raw.len() <= max_bytes {
        return (raw, false);
    }
    let head_budget = max_bytes / 2;
    let tail_budget = max_bytes - head_budget;
    let mut head_end = 0;
    for (idx, ch) in raw.char_indices() {
        if idx + ch.len_utf8() > head_budget {
            break;
        }
        head_end = idx + ch.len_utf8();
    }
    let tail_target = raw.len().saturating_sub(tail_budget);
    let mut tail_start = raw.len();
    for (idx, _) in raw.char_indices() {
        if idx >= tail_target {
            tail_start = idx;
            break;
        }
    }
    let omitted = tail_start.saturating_sub(head_end);
    (
        format!(
            "{}\n... [truncated {omitted} bytes] ...\n{}",
            &raw[..head_end],
            &raw[tail_start..]
        ),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_removes_csi_and_osc_sequences() {
        let raw = "\x1b]0;Window Title\x07\x1b[32mOK\x1b[0m \x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\";
        assert_eq!(strip_ansi(raw), "OK link");
    }

    #[test]
    fn collapse_carriage_returns_folds_progress_bars_and_preserves_lines() {
        let raw = "   Compiling ring v0.17.14\r\n    Building [===>] 426/434\r   Compiling rustls v0.23.43\r\nLoading...\r          \r\nDone\r\n";
        assert_eq!(
            collapse_carriage_returns(raw),
            "   Compiling ring v0.17.14\n   Compiling rustls v0.23.43\nDone\n"
        );
        assert_eq!(collapse_carriage_returns("a\r\n\r\nb\r\n"), "a\n\nb\n");
        assert_eq!(collapse_carriage_returns("10%\r50%\r100%\r"), "100%");
    }

    #[test]
    fn decode_process_output_preserves_utf8_and_truncated_utf8_tail() {
        let text = "中文输出正常";
        assert_eq!(decode_process_output(text.as_bytes()), text);
        // Truncated final UTF-8 multi-byte character must stay UTF-8 (not mis-decoded as OEMCP).
        let truncated = &text.as_bytes()[..text.len() - 1];
        let decoded = decode_process_output(truncated);
        assert!(decoded.starts_with("中文输出正"), "decoded={decoded:?}");
    }
}
