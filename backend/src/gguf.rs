//! Bounded, read-only inspection of GGUF model headers and tensor descriptors.
use serde_json::{Value, json};
use std::io::{self, Read, Seek, SeekFrom};

const MAX_HEADER_BYTES: u64 = 64 * 1024 * 1024;
const MAX_METADATA: u64 = 100_000;
const MAX_TENSORS: u64 = 250_000;
const MAX_STRING_BYTES: u64 = 16 * 1024 * 1024;
const SHOWN_METADATA: usize = 120;
const SHOWN_TENSORS: usize = 160;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

struct Header<'a, R> {
    input: &'a mut R,
    start: u64,
    file_size: u64,
}

impl<R: Read + Seek> Header<'_, R> {
    fn position(&mut self) -> io::Result<u64> {
        self.input.stream_position()
    }

    fn check(&mut self, bytes: u64) -> io::Result<()> {
        let used = self.position()?.saturating_sub(self.start);
        if used.checked_add(bytes).is_none_or(|n| n > MAX_HEADER_BYTES) {
            return Err(invalid("GGUF header exceeds the 64 MiB inspection limit"));
        }
        if self
            .position()?
            .checked_add(bytes)
            .is_none_or(|end| end > self.file_size)
        {
            return Err(invalid("GGUF header is truncated"));
        }
        Ok(())
    }

    fn read<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        self.check(N as u64)?;
        let mut bytes = [0; N];
        self.input.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.read::<1>()?[0])
    }
    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.read()?))
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.read()?))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.read()?))
    }
    fn skip(&mut self, bytes: u64) -> io::Result<()> {
        self.check(bytes)?;
        let n = i64::try_from(bytes).map_err(|_| invalid("GGUF field is too large"))?;
        self.input.seek(SeekFrom::Current(n))?;
        Ok(())
    }
    fn string(&mut self, preview: usize) -> io::Result<String> {
        let len = self.u64()?;
        if len > MAX_STRING_BYTES {
            return Err(invalid("GGUF string exceeds the 16 MiB inspection limit"));
        }
        let count = len.min(preview as u64) as usize;
        self.check(len)?;
        let mut bytes = vec![0; count];
        self.input.read_exact(&mut bytes)?;
        self.input
            .seek(SeekFrom::Current((len - count as u64) as i64))?;
        let value = String::from_utf8_lossy(&bytes)
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>();
        Ok(if len > count as u64 {
            format!("{value}…")
        } else {
            value
        })
    }
    fn value(&mut self, kind: u32) -> io::Result<String> {
        Ok(match kind {
            0 => self.u8()?.to_string(),
            1 => (self.u8()? as i8).to_string(),
            2 => self.u16()?.to_string(),
            3 => (self.u16()? as i16).to_string(),
            4 => self.u32()?.to_string(),
            5 => (self.u32()? as i32).to_string(),
            6 => format!("{}", f32::from_le_bytes(self.read()?)),
            7 => match self.u8()? {
                0 => "false".into(),
                1 => "true".into(),
                _ => return Err(invalid("GGUF boolean is invalid")),
            },
            8 => self.string(240)?,
            9 => {
                let element = self.u32()?;
                let count = self.u64()?;
                if count > MAX_METADATA {
                    return Err(invalid("GGUF metadata array exceeds the inspection limit"));
                }
                let width = match element {
                    0 | 1 | 7 => Some(1),
                    2 | 3 => Some(2),
                    4 | 5 | 6 => Some(4),
                    10 | 11 | 12 => Some(8),
                    8 => None,
                    _ => return Err(invalid("GGUF metadata array has an unknown value type")),
                };
                if let Some(width) = width {
                    self.skip(count.saturating_mul(width))?;
                } else {
                    for _ in 0..count {
                        let len = self.u64()?;
                        if len > MAX_STRING_BYTES {
                            return Err(invalid("GGUF array string exceeds the inspection limit"));
                        }
                        self.skip(len)?;
                    }
                }
                format!("[{count} values]")
            }
            10 => self.u64()?.to_string(),
            11 => (self.u64()? as i64).to_string(),
            12 => format!("{}", f64::from_le_bytes(self.read()?)),
            _ => return Err(invalid("GGUF metadata uses an unknown value type")),
        })
    }
}

fn tensor_type(kind: u32) -> &'static str {
    match kind {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        6 => "Q5_0",
        7 => "Q5_1",
        8 => "Q8_0",
        10 => "Q2_K",
        11 => "Q3_K",
        12 => "Q4_K",
        13 => "Q5_K",
        14 => "Q6_K",
        15 => "Q8_K",
        30 => "BF16",
        _ => "GGML type",
    }
}

pub fn inspect<R: Read + Seek>(input: &mut R) -> io::Result<Value> {
    let file_size = input.seek(SeekFrom::End(0))?;
    input.seek(SeekFrom::Start(0))?;
    let start = input.stream_position()?;
    let mut header = Header {
        input,
        start,
        file_size,
    };
    if header.read::<4>()? != *b"GGUF" {
        return Err(invalid("This file does not have a GGUF header"));
    }
    let version = header.u32()?;
    if !(1..=3).contains(&version) {
        return Err(invalid("This GGUF version is not supported for inspection"));
    }
    let tensor_count = header.u64()?;
    let metadata_count = header.u64()?;
    if tensor_count > MAX_TENSORS || metadata_count > MAX_METADATA {
        return Err(invalid(
            "GGUF header declares too many metadata entries or tensors",
        ));
    }
    let mut metadata = Vec::with_capacity((metadata_count as usize).min(SHOWN_METADATA));
    let mut alignment = 32u64;
    for index in 0..metadata_count {
        let key = header.string(512)?;
        let kind = header.u32()?;
        let value = header.value(kind)?;
        if key == "general.alignment"
            && let Ok(parsed) = value.parse::<u64>()
            && parsed > 0
            && parsed <= 1_048_576
        {
            alignment = parsed;
        }
        if (index as usize) < SHOWN_METADATA {
            metadata.push(json!({"key":key,"value":value}));
        }
    }
    let mut tensors = Vec::with_capacity((tensor_count as usize).min(SHOWN_TENSORS));
    for index in 0..tensor_count {
        let name = header.string(240)?;
        let dimensions = header.u32()?;
        if dimensions == 0 || dimensions > 4 {
            return Err(invalid("GGUF tensor has an unsupported dimension count"));
        }
        let mut shape = Vec::with_capacity(dimensions as usize);
        for _ in 0..dimensions {
            shape.push(header.u64()?);
        }
        let kind = header.u32()?;
        let offset = header.u64()?;
        if (index as usize) < SHOWN_TENSORS {
            tensors.push(json!({
                "name":name,
                "shape":shape,
                "type":format!("{} ({kind})",tensor_type(kind)),
                "offset":offset
            }));
        }
    }
    let descriptor_end = header.position()?;
    let data_offset = if tensor_count == 0 {
        descriptor_end
    } else {
        descriptor_end
            .checked_add(alignment - 1)
            .ok_or_else(|| invalid("GGUF alignment overflow"))?
            / alignment
            * alignment
    };
    if data_offset > file_size {
        return Err(invalid(
            "GGUF tensor data begins beyond the end of the file",
        ));
    }
    Ok(json!({
        "version":version,
        "tensorCount":tensor_count,
        "metadataCount":metadata_count,
        "alignment":alignment,
        "dataOffset":data_offset,
        "fileSize":file_size,
        "metadata":metadata,
        "metadataTruncated":metadata_count as usize > SHOWN_METADATA,
        "tensors":tensors,
        "tensorsTruncated":tensor_count as usize > SHOWN_TENSORS
    }))
}

#[cfg(test)]
mod tests {
    use super::inspect;
    use std::io::Cursor;

    fn string(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(&(value.len() as u64).to_le_bytes());
        out.extend_from_slice(value.as_bytes());
    }

    #[test]
    fn inspects_gguf_header_metadata_and_tensor_descriptors_without_loading_weights() {
        let mut bytes = b"GGUF".to_vec();
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&2u64.to_le_bytes());
        string(&mut bytes, "general.architecture");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        string(&mut bytes, "llama");
        string(&mut bytes, "general.alignment");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&32u32.to_le_bytes());
        string(&mut bytes, "token_embd.weight");
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[4096u64, 32000u64].map(u64::to_le_bytes).concat());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        let end = bytes.len() as u64;
        let aligned = (end + 31) / 32 * 32;
        bytes.resize(aligned as usize + 64, 0);

        let parsed = inspect(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(parsed["version"], 3);
        assert_eq!(parsed["tensorCount"], 1);
        assert_eq!(parsed["metadataCount"], 2);
        assert_eq!(parsed["alignment"], 32);
        assert_eq!(parsed["metadata"][0]["value"], "llama");
        assert_eq!(parsed["tensors"][0]["name"], "token_embd.weight");
        assert_eq!(parsed["tensors"][0]["shape"][1], 32000);
        assert!(parsed["dataOffset"].as_u64().unwrap() >= end);
    }

    #[test]
    fn rejects_non_gguf_and_truncated_headers() {
        assert!(inspect(&mut Cursor::new(b"nope".to_vec())).is_err());
        assert!(inspect(&mut Cursor::new(b"GGUF\x03".to_vec())).is_err());
    }
}
