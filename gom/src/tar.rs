//! Minimal ustar archive writer.

pub struct Tar {
    pub data: Vec<u8>,
    /// Every file added: (path, size, SHA-256), for [`Tar::manifest`].
    files: Vec<(String, usize, [u8; 32])>,
}

impl Tar {
    pub fn new() -> Tar {
        Tar { data: Vec::new(), files: Vec::new() }
    }

    /// The system file manifest (`/sys/manifest.txt`): a few `#` comment
    /// lines, then `<sha256 hex>  <size>  /sys/<path>` for every file added
    /// so far, sorted by path.
    pub fn manifest(&self, system: &str) -> String {
        let mut files: Vec<&(String, usize, [u8; 32])> = self.files.iter().collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let mut s = format!("# Ochre system file manifest\n# {}\n# sha256  size  path\n", system);
        for (path, size, hash) in files {
            s.push_str(&format!("{}  {}  /sys/{}\n", sha256::hex(hash), size, path));
        }
        s
    }

    fn header(&mut self, name: &str, size: usize, kind: u8, mode: u32) {
        let mut h = [0u8; 512];
        let (prefix, base) = if name.len() > 99 {
            let i = name[..name.len().min(155)].rfind('/').expect("path too long for ustar");
            (&name[..i], &name[i + 1..])
        } else {
            ("", name)
        };
        h[..base.len()].copy_from_slice(base.as_bytes());
        write_octal(&mut h[100..108], mode as u64);
        write_octal(&mut h[108..116], 0);
        write_octal(&mut h[116..124], 0);
        write_octal(&mut h[124..136], size as u64);
        write_octal(&mut h[136..148], 1_764_115_200); // fixed mtime for reproducible builds
        h[148..156].copy_from_slice(b"        ");
        h[156] = kind;
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        let sum: u32 = h.iter().map(|&b| b as u32).sum();
        let s = format!("{:06o}\0 ", sum);
        h[148..156].copy_from_slice(s.as_bytes());
        self.data.extend_from_slice(&h);
    }

    pub fn add_dir(&mut self, name: &str) {
        let n = format!("{}/", name.trim_end_matches('/'));
        self.header(&n, 0, b'5', 0o755);
    }

    pub fn add_file(&mut self, name: &str, data: &[u8]) {
        self.files.push((name.trim_start_matches('/').to_string(), data.len(), sha256::digest(data)));
        self.header(name, data.len(), b'0', 0o644);
        self.data.extend_from_slice(data);
        let pad = (512 - data.len() % 512) % 512;
        self.data.extend(std::iter::repeat_n(0u8, pad));
    }

    pub fn finish(mut self) -> Vec<u8> {
        self.data.extend(std::iter::repeat_n(0u8, 1024));
        self.data
    }
}

fn write_octal(dst: &mut [u8], v: u64) {
    let s = format!("{:0width$o}\0", v, width = dst.len() - 1);
    dst.copy_from_slice(s.as_bytes());
}
