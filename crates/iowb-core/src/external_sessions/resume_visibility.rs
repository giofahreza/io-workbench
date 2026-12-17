use std::{
    fs::OpenOptions,
    io::{BufRead, BufReader, Seek, SeekFrom, Write},
    ops::Range,
    path::Path,
};

use serde_json::Value;

/// Make a Claude Code print-mode transcript eligible for the native `/resume`
/// picker. Claude marks print-mode records with `entrypoint: sdk-cli`, while
/// the picker only lists sessions entered through the CLI. Keep every other
/// transcript byte unchanged and preserve the file size so existing readers
/// and byte cursors remain valid.
pub(crate) fn mark_claude_transcript_cli_resumable(path: &Path) -> std::io::Result<bool> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Ok(false);
    }

    let mut reader = BufReader::new(file.try_clone()?);
    let mut line = Vec::new();
    let mut patches = Vec::new();
    let mut offset = 0u64;
    loop {
        line.clear();
        let line_length = reader.read_until(b'\n', &mut line)?;
        if line_length == 0 {
            break;
        }

        if let Ok(line_text) = std::str::from_utf8(&line)
            && let Ok(value) = serde_json::from_str::<Value>(line_text)
            && value.get("entrypoint").and_then(Value::as_str) == Some("sdk-cli")
        {
            let range = top_level_string_value_range(line_text, "entrypoint").ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Claude transcript entrypoint could not be located",
                )
            })?;
            let token_length = range.end.saturating_sub(range.start);
            let replacement_length = "\"cli\"".len();
            if token_length < replacement_length {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Claude transcript entrypoint token is unexpectedly short",
                ));
            }
            let mut replacement = b"\"cli\"".to_vec();
            replacement.resize(token_length, b' ');
            patches.push((offset + range.start as u64, replacement));
        }

        offset += line_length as u64;
    }

    if patches.is_empty() {
        return Ok(false);
    }

    let after = file.metadata()?;
    if before.len() != offset
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "Claude transcript changed while its entrypoints were being inspected",
        ));
    }

    for (offset, replacement) in patches {
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(&replacement)?;
    }
    file.sync_data()?;
    Ok(true)
}

fn top_level_string_value_range(line: &str, target: &str) -> Option<Range<usize>> {
    let bytes = line.as_bytes();
    let mut index = skip_json_whitespace(bytes, 0);
    if bytes.get(index) != Some(&b'{') {
        return None;
    }
    index += 1;

    loop {
        index = skip_json_whitespace(bytes, index);
        if bytes.get(index) == Some(&b'}') {
            return None;
        }

        let key_start = index;
        let key_end = json_string_end(bytes, key_start)?;
        let key = serde_json::from_str::<String>(&line[key_start..key_end]).ok()?;
        index = skip_json_whitespace(bytes, key_end);
        if bytes.get(index) != Some(&b':') {
            return None;
        }
        let value_start = skip_json_whitespace(bytes, index + 1);
        let value_end = json_value_end(bytes, value_start)?;

        if key == target
            && serde_json::from_str::<String>(&line[value_start..value_end])
                .ok()
                .as_deref()
                == Some("sdk-cli")
        {
            return Some(value_start..value_end);
        }

        index = skip_json_whitespace(bytes, value_end);
        match bytes.get(index) {
            Some(b',') => index += 1,
            Some(b'}') => return None,
            _ => return None,
        }
    }
}

fn skip_json_whitespace(bytes: &[u8], mut index: usize) -> usize {
    while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
        index += 1;
    }
    index
}

fn json_string_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index = index.checked_add(2)?,
            b'"' => return Some(index + 1),
            _ => index += 1,
        }
    }
    None
}

fn json_value_end(bytes: &[u8], start: usize) -> Option<usize> {
    match bytes.get(start)? {
        b'"' => json_string_end(bytes, start),
        b'{' | b'[' => {
            let mut closers = vec![if bytes[start] == b'{' { b'}' } else { b']' }];
            let mut index = start + 1;
            while index < bytes.len() {
                match bytes[index] {
                    b'"' => index = json_string_end(bytes, index)?,
                    b'{' => {
                        closers.push(b'}');
                        index += 1;
                    }
                    b'[' => {
                        closers.push(b']');
                        index += 1;
                    }
                    b'}' | b']' => {
                        if closers.pop() != Some(bytes[index]) {
                            return None;
                        }
                        index += 1;
                        if closers.is_empty() {
                            return Some(index);
                        }
                    }
                    _ => index += 1,
                }
            }
            None
        }
        _ => {
            let mut index = start;
            while bytes.get(index).is_some_and(|byte| {
                !byte.is_ascii_whitespace() && !matches!(byte, b',' | b'}' | b']')
            }) {
                index += 1;
            }
            (index > start).then_some(index)
        }
    }
}
