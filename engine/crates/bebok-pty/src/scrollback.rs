/// Byte ring buffer with a fixed maximum size.
#[derive(Debug, Clone)]
pub struct Scrollback {
    buf: Vec<u8>,
    max: usize,
}

impl Scrollback {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max: max_bytes,
        }
    }

    pub fn append(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
        self.trim();
    }

    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    fn trim(&mut self) {
        if self.buf.len() <= self.max {
            return;
        }
        let excess = self.buf.len() - self.max;
        let mut cut = excess;
        while cut < self.buf.len() && self.buf[cut] != b'\n' {
            cut += 1;
        }
        if cut < self.buf.len() {
            cut += 1;
        }
        self.buf.drain(..cut);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_to_newline_boundary() {
        let mut sb = Scrollback::new(8);
        sb.append(b"one\ntwo\n");
        sb.append(b"three");
        let bytes = sb.bytes();
        assert!(bytes.starts_with(b"two\n") || bytes.starts_with(b"three"));
    }
}
