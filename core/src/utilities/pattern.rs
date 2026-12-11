// Config block: MAX_SIG_BYTES = 128; скан идёт по SizeOfImage модуля, остановка на первом совпадении.
use crate::{memory, modules};

pub const MAX_SIG_BYTES: usize = 128;

#[derive(Clone, Debug, Default)]
pub struct Pattern {
    bytes: Vec<u8>,
    mask: Vec<bool>,
}

impl Pattern {
    /// Разбирает строку вида "48 8B C4 ? 55".
    pub fn parse(text: &str) -> Option<Self> {
        let mut bytes = Vec::new();
        let mut mask = Vec::new();
        for part in text.split_whitespace() {
            if bytes.len() >= MAX_SIG_BYTES {
                return None;
            }
            if part == "?" || part == "??" {
                bytes.push(0);
                mask.push(false);
            } else {
                bytes.push(u8::from_str_radix(part, 16).ok()?);
                mask.push(true);
            }
        }
        if bytes.len() < 4 {
            return None;
        }
        Some(Self { bytes, mask })
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Скан в [start, start+len). Возвращает абсолютный адрес первого совпадения.
    pub fn scan(&self, start: usize, len: usize) -> Option<usize> {
        if start == 0 || len < self.bytes.len() || self.bytes.is_empty() {
            return None;
        }
        const PAGE_SIZE: usize = 4096;
        let limit = start.checked_add(len)?;
        let mut cursor = start;
        let mut carry = Vec::new();
        while cursor < limit {
            let count = (PAGE_SIZE - cursor % PAGE_SIZE).min(limit - cursor);
            if let Some(bytes) = memory::read_bytes(cursor, count) {
                let origin = cursor - carry.len();
                carry.extend_from_slice(&bytes);
                if let Some(offset) = self.scan_bytes(&carry) {
                    return Some(origin + offset);
                }
                let keep = (self.len() - 1).min(carry.len());
                carry.drain(..carry.len() - keep);
            } else {
                carry.clear();
            }
            cursor += count;
        }
        None
    }

    /// Скан в [start, start+len) со сбором ВСЕХ совпадений (в отличие от `scan`).
    /// Нужен для случаев, когда сигнатура встречается несколько раз (например,
    /// две почти идентичные инстанциации одной функции в rendersystemdx11.dll).
    pub fn scan_all(&self, start: usize, len: usize) -> Vec<usize> {
        let mut hits = Vec::new();
        if start == 0 || len < self.bytes.len() || self.bytes.is_empty() {
            return hits;
        }
        const PAGE_SIZE: usize = 4096;
        let Some(limit) = start.checked_add(len) else {
            return hits;
        };
        let mut cursor = start;
        let mut carry = Vec::new();
        while cursor < limit {
            let count = (PAGE_SIZE - cursor % PAGE_SIZE).min(limit - cursor);
            if let Some(bytes) = memory::read_bytes(cursor, count) {
                let origin = cursor - carry.len();
                carry.extend_from_slice(&bytes);
                let mut from = 0;
                while from + self.len() <= carry.len() {
                    match self.scan_bytes(&carry[from..]) {
                        Some(offset) => {
                            hits.push(origin + from + offset);
                            from += offset + 1;
                        }
                        None => break,
                    }
                }
                let keep = (self.len() - 1).min(carry.len());
                carry.drain(..carry.len() - keep);
            } else {
                carry.clear();
            }
            cursor += count;
        }
        hits
    }

    pub fn scan_bytes(&self, bytes: &[u8]) -> Option<usize> {
        if self.is_empty() || !self.mask.iter().any(|&m| m) {
            return None;
        }
        bytes.windows(self.len()).position(|window| {
            self.mask
                .iter()
                .enumerate()
                .all(|(i, &m)| !m || window[i] == self.bytes[i])
        })
    }

    /// Проверяет, что по адресу лежит ровно эта сигнатура.
    pub fn matches(&self, address: usize) -> bool {
        memory::read_bytes(address, self.len())
            .is_some_and(|bytes| self.scan_bytes(&bytes) == Some(0))
    }
}

/// Сканирует образ загруженного модуля (например "client.dll").
pub fn scan_module(module: &str, pattern: &str) -> Option<usize> {
    let pat = Pattern::parse(pattern)?;
    let base = modules::module_base(module)?;
    let size = modules::module_size(module)?;
    pat.scan(base, size)
}

/// Все совпадения сигнатуры в образе загруженного модуля.
pub fn scan_module_all(module: &str, pattern: &str) -> Vec<usize> {
    let Some(pat) = Pattern::parse(pattern) else {
        return Vec::new();
    };
    let (Some(base), Some(size)) = (modules::module_base(module), modules::module_size(module))
    else {
        return Vec::new();
    };
    pat.scan_all(base, size)
}
