//! Minimal NumPy `.npy` reader for the voice style tensors
//! (`style_ttl.npy` [1,50,256] f32, `style_dp.npy` [1,8,16] f32).
//! Supports v1.x/v2.x headers, C-order, little-endian f4/f8 — the exact
//! shapes the reference loader validates.

use std::path::Path;

use anyhow::{anyhow, Result};

#[derive(Debug)]
pub struct NpyArray {
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

pub fn load_f32(path: &Path) -> Result<NpyArray> {
    let bytes = std::fs::read(path).map_err(|e| anyhow!("read npy {}: {e}", path.display()))?;
    parse_f32(&bytes).map_err(|e| anyhow!("parse npy {}: {e}", path.display()))
}

pub fn parse_f32(bytes: &[u8]) -> Result<NpyArray> {
    const MAGIC: &[u8; 6] = b"\x93NUMPY";
    if bytes.len() < 10 || &bytes[0..6] != MAGIC {
        return Err(anyhow!("missing NPY magic"));
    }
    let major = bytes[6];
    let header_len: usize = match major {
        1 => u16::from_le_bytes([bytes[8], bytes[9]]) as usize,
        2 | 3 => {
            if bytes.len() < 12 {
                return Err(anyhow!("truncated v{major} header"));
            }
            u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize
        }
        _ => return Err(anyhow!("unsupported NPY version {major}")),
    };
    let header_start: usize = if major == 1 { 10 } else { 12 };
    let header_end = header_start
        .checked_add(header_len)
        .ok_or_else(|| anyhow!("header length overflow"))?;
    if bytes.len() < header_end {
        return Err(anyhow!("truncated header"));
    }
    let header = std::str::from_utf8(&bytes[header_start..header_end])
        .map_err(|_| anyhow!("header is not utf-8"))?;

    let descr = dict_string_field(header, "descr")?;
    if descr != "<f4" && descr != "<f8" {
        return Err(anyhow!("unsupported dtype '{descr}'"));
    }
    if dict_bool_field(header, "fortran_order")? {
        return Err(anyhow!("fortran-order arrays are not supported"));
    }
    let shape = dict_shape_field(header)?;
    let elements: usize = shape.iter().product();

    let raw = &bytes[header_end..];
    let mut data = Vec::with_capacity(elements);
    match descr.as_str() {
        "<f4" => {
            if raw.len() < elements * 4 {
                return Err(anyhow!("data shorter than shape"));
            }
            for chunk in raw[..elements * 4].as_chunks::<4>().0 {
                data.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
        }
        "<f8" => {
            if raw.len() < elements * 8 {
                return Err(anyhow!("data shorter than shape"));
            }
            for chunk in raw[..elements * 8].as_chunks::<8>().0 {
                let mut buf = [0u8; 8];
                buf.copy_from_slice(chunk);
                data.push(f64::from_le_bytes(buf) as f32);
            }
        }
        _ => return Err(anyhow!("unsupported dtype '{descr}'")),
    }
    Ok(NpyArray { shape, data })
}

fn dict_string_field(header: &str, key: &str) -> Result<String> {
    let needle = format!("'{key}':");
    let rest = header
        .find(&needle)
        .or_else(|| header.find(&format!("\"{key}\":")))
        .map(|i| &header[i + needle.len()..])
        .ok_or_else(|| anyhow!("missing '{key}' in header"))?;
    let rest = rest.trim_start();
    let quote = rest
        .chars()
        .next()
        .filter(|&c| c == '\'' || c == '"')
        .ok_or_else(|| anyhow!("unquoted '{key}'"))?;
    let value_end = rest[1..]
        .find(quote)
        .ok_or_else(|| anyhow!("unterminated '{key}'"))?;
    Ok(rest[1..1 + value_end].to_string())
}

fn dict_bool_field(header: &str, key: &str) -> Result<bool> {
    let needle = format!("'{key}':");
    let rest = header
        .find(&needle)
        .map(|i| &header[i + needle.len()..])
        .ok_or_else(|| anyhow!("missing '{key}' in header"))?;
    let rest = rest.trim_start();
    if rest.starts_with("True") {
        Ok(true)
    } else if rest.starts_with("False") {
        Ok(false)
    } else {
        Err(anyhow!("bad bool for '{key}'"))
    }
}

fn dict_shape_field(header: &str) -> Result<Vec<usize>> {
    let key = "'shape':";
    let rest = header
        .find(key)
        .map(|i| &header[i + key.len()..])
        .ok_or_else(|| anyhow!("missing 'shape' in header"))?;
    let open = rest.find('(').ok_or_else(|| anyhow!("bad shape"))?;
    let close = rest.find(')').ok_or_else(|| anyhow!("bad shape"))?;
    if close <= open {
        return Err(anyhow!("bad shape"));
    }
    let inner = &rest[open + 1..close];
    let mut shape = Vec::new();
    for part in inner.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        shape.push(
            part.parse::<usize>()
                .map_err(|_| anyhow!("bad shape dim '{part}'"))?,
        );
    }
    if shape.is_empty() {
        return Err(anyhow!("empty shape"));
    }
    Ok(shape)
}
