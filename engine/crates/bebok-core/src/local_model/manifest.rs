//! Hardcoded local-model manifests and the llama.cpp release asset table.

use std::path::{Path, PathBuf};

/// llama.cpp release tag whose `llama-server` the engine downloads.
pub const LLAMA_TAG: &str = "b13412";

/// Provider name local models are addressed by (`local/<id>`).
pub const LOCAL_PROVIDER: &str = "local";

/// One downloadable model file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFile {
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

impl ModelFile {
    /// File name = last URL path segment.
    pub fn file_name(&self) -> &'static str {
        self.url.rsplit('/').next().unwrap_or(self.url)
    }
}

/// One local model: weights, optional vision projector and run flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelManifest {
    pub id: &'static str,
    pub name: &'static str,
    pub model: ModelFile,
    pub mmproj: Option<ModelFile>,
    pub context: u64,
    pub supports_images: bool,
    pub supports_tools: bool,
    /// Extra `llama-server` flags (host/port/model paths are added by the manager).
    pub run_flags: &'static [&'static str],
}

impl ModelManifest {
    /// All files of the model, weights first.
    pub fn files(&self) -> Vec<ModelFile> {
        let mut out = vec![self.model];
        out.extend(self.mmproj);
        out
    }

    /// Sum of all file sizes in bytes.
    pub fn total_size(&self) -> u64 {
        self.files().iter().map(|f| f.size).sum()
    }

    /// Model id as addressed in config (`local/<id>`).
    pub fn qualified_id(&self) -> String {
        format!("{LOCAL_PROVIDER}/{}", self.id)
    }
}

const MANIFESTS: &[ModelManifest] = &[ModelManifest {
    id: "minicpm-v-4.7-1b",
    name: "MiniCPM-V 4.7 1B (Q4_K_M)",
    model: ModelFile {
        url: "https://huggingface.co/openbmb/MiniCPM-V-4.7-1B-gguf/resolve/main/MiniCPM-V-4_7-1B-Q4_K_M.gguf",
        size: 672_003_680,
        sha256: "f18f594747e5317ab490cff9c06339c9cfb89acbe2f02ebc48a4e167bc23576d",
    },
    mmproj: Some(ModelFile {
        url: "https://huggingface.co/openbmb/MiniCPM-V-4.7-1B-gguf/resolve/main/mmproj-model-f16.gguf",
        size: 1_110_117_984,
        sha256: "fb9cc047a3cdad5317fd8433a4aeda2d22f00f02ca4bd93b34ad84165b25a900",
    }),
    context: 8192,
    supports_images: true,
    supports_tools: true,
    run_flags: &["-c", "8192", "--jinja", "--min-p", "0.0"],
}];

/// Every known local model.
pub fn manifests() -> &'static [ModelManifest] {
    MANIFESTS
}

/// Look a model up by id (case-insensitive; a `local/` prefix is accepted).
pub fn find(id: &str) -> Option<&'static ModelManifest> {
    let id = id.strip_prefix("local/").unwrap_or(id);
    MANIFESTS.iter().find(|m| m.id.eq_ignore_ascii_case(id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
    Macos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X64,
    Arm64,
}

/// GPU / compute backend of a llama.cpp build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Cpu,
    Vulkan,
    Cuda,
    Metal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
}

impl Platform {
    /// The platform this engine was compiled for, `None` when unsupported.
    pub fn current() -> Option<Self> {
        let os = if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "linux") {
            Os::Linux
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            return None;
        };
        let arch = if cfg!(target_arch = "x86_64") {
            Arch::X64
        } else if cfg!(target_arch = "aarch64") {
            Arch::Arm64
        } else {
            return None;
        };
        Some(Self { os, arch })
    }

    /// Default backend: CPU on Windows/Linux, Metal on macOS.
    pub fn default_backend(&self) -> Backend {
        match self.os {
            Os::Macos => Backend::Metal,
            _ => Backend::Cpu,
        }
    }
}

/// Release asset name for `platform` + `backend` at [`LLAMA_TAG`].
pub fn llama_asset(platform: Platform, backend: Backend) -> Option<&'static str> {
    use {Arch::*, Backend::*, Os::*};
    match (platform.os, platform.arch, backend) {
        (Windows, X64, Cpu) => Some("llama-b13412-bin-win-cpu-x64.zip"),
        (Windows, X64, Vulkan) => Some("llama-b13412-bin-win-vulkan-x64.zip"),
        (Windows, X64, Cuda) => Some("llama-b13412-bin-win-cuda-12.4-x64.zip"),
        (Linux, X64, Cpu) => Some("llama-b13412-bin-ubuntu-x64.tar.gz"),
        (Linux, X64, Vulkan) => Some("llama-b13412-bin-ubuntu-vulkan-x64.tar.gz"),
        (Macos, Arm64, Metal | Cpu) => Some("llama-b13412-bin-macos-arm64.tar.gz"),
        _ => None,
    }
}

/// Default asset for the current platform.
pub fn default_llama_asset() -> Option<&'static str> {
    let p = Platform::current()?;
    llama_asset(p, p.default_backend())
}

/// Download URL of a llama.cpp release asset.
pub fn llama_asset_url(asset: &str) -> String {
    format!("https://github.com/ggml-org/llama.cpp/releases/download/{LLAMA_TAG}/{asset}")
}

/// `<data dir>/models/<id>/` (`data_dir` is the engine's `.../bebok` root).
pub fn model_dir(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("models").join(id)
}

/// `<data dir>/llama/<tag>/`.
pub fn llama_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("llama").join(LLAMA_TAG)
}

/// Executable name of llama-server on this OS.
pub fn llama_server_exe() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_values_match_stage0() {
        let m = find("minicpm-v-4.7-1b").expect("manifest");
        assert_eq!(m.model.file_name(), "MiniCPM-V-4_7-1B-Q4_K_M.gguf");
        assert_eq!(m.model.size, 672_003_680);
        let mmproj = m.mmproj.expect("mmproj");
        assert_eq!(mmproj.file_name(), "mmproj-model-f16.gguf");
        assert_eq!(mmproj.size, 1_110_117_984);
        assert_eq!(m.total_size(), 672_003_680 + 1_110_117_984);
        assert_eq!(m.files().len(), 2);
        assert_eq!(m.run_flags, &["-c", "8192", "--jinja", "--min-p", "0.0"]);
        assert_eq!(m.qualified_id(), "local/minicpm-v-4.7-1b");
        for f in m.files() {
            assert_eq!(f.sha256.len(), 64);
            assert!(f.sha256.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn find_accepts_prefix_and_case() {
        assert!(find("local/MiniCPM-V-4.7-1B").is_some());
        assert!(find("nope").is_none());
    }

    #[test]
    fn asset_table() {
        let win = Platform {
            os: Os::Windows,
            arch: Arch::X64,
        };
        let linux = Platform {
            os: Os::Linux,
            arch: Arch::X64,
        };
        let mac = Platform {
            os: Os::Macos,
            arch: Arch::Arm64,
        };
        assert_eq!(
            llama_asset(win, win.default_backend()),
            Some("llama-b13412-bin-win-cpu-x64.zip")
        );
        assert_eq!(
            llama_asset(win, Backend::Cuda),
            Some("llama-b13412-bin-win-cuda-12.4-x64.zip")
        );
        assert_eq!(
            llama_asset(win, Backend::Vulkan),
            Some("llama-b13412-bin-win-vulkan-x64.zip")
        );
        assert_eq!(
            llama_asset(linux, linux.default_backend()),
            Some("llama-b13412-bin-ubuntu-x64.tar.gz")
        );
        assert_eq!(
            llama_asset(linux, Backend::Vulkan),
            Some("llama-b13412-bin-ubuntu-vulkan-x64.tar.gz")
        );
        assert_eq!(
            llama_asset(mac, mac.default_backend()),
            Some("llama-b13412-bin-macos-arm64.tar.gz")
        );
        assert_eq!(
            llama_asset(
                Platform {
                    os: Os::Macos,
                    arch: Arch::X64
                },
                Backend::Cpu
            ),
            None
        );
        assert_eq!(
            llama_asset_url("x.zip"),
            "https://github.com/ggml-org/llama.cpp/releases/download/b13412/x.zip"
        );
    }

    #[test]
    fn paths() {
        let d = Path::new("data");
        assert_eq!(
            model_dir(d, "m"),
            Path::new("data").join("models").join("m")
        );
        assert_eq!(llama_dir(d), Path::new("data").join("llama").join("b13412"));
    }
}
