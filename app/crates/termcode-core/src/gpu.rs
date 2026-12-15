//! GPU choice, made before the UI starts. wgpu loads every Vulkan driver on the machine (~30 MB
//! PSS for lavapipe, nouveau, etc.) and EGL as well; on hybrid machines its own pick can also be a GPU
//! that can't present. So throbac tries, in order: Vulkan with only the display GPU's driver,
//! Vulkan with all drivers, then GL. The UI applies one attempt's env vars per process start.

use std::fs;
use std::path::Path;

/// Env vars for one attempt.
pub type Attempt = Vec<(&'static str, &'static str)>;

/// Vulkan loader driver-manifest glob for a kernel GPU driver.
fn icd_glob(kernel_driver: &str) -> Option<&'static str> {
    Some(match kernel_driver {
        "nvidia" => "nvidia*",
        "nouveau" => "nouveau*",
        "i915" | "xe" => "intel*",
        "amdgpu" | "radeon" => "radeon*,amd*",
        _ => return None,
    })
}

/// The driver glob of the GPU that drives the display, from `/sys/class/drm` (`drm`).
/// A GPU with a connected output wins; when several have one (a laptop's panel on the iGPU and a
/// monitor on the NVIDIA's HDMI), the boot GPU (`boot_vga`), which X renders with: drawing on the
/// other one means a copy between GPUs every frame, and stalls. Otherwise a GPU that lists no
/// outputs at all: the NVIDIA driver without kernel modesetting hides its outputs, while an unused
/// iGPU lists them as disconnected. Cards are taken in name order (the directory's isn't fixed).
pub fn display_icd(drm: &Path) -> Option<&'static str> {
    let mut names: Vec<String> = fs::read_dir(drm).ok()?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    let mut hidden_outputs = None;
    let mut connected = None;
    for card in names.iter().filter(|n| n.starts_with("card") && !n.contains('-')) {
        let Ok(driver) = fs::read_link(drm.join(card).join("device/driver")) else { continue };
        let Some(glob) = driver.file_name().and_then(|d| icd_glob(&d.to_string_lossy())) else { continue };
        let prefix = format!("{card}-");
        let outputs: Vec<_> = names.iter().filter(|n| n.starts_with(&prefix)).collect();
        if outputs.iter().any(|o| fs::read_to_string(drm.join(o).join("status")).is_ok_and(|s| s.trim() == "connected")) {
            if fs::read_to_string(drm.join(card).join("device/boot_vga")).is_ok_and(|b| b.trim() == "1") {
                return Some(glob);
            }
            connected.get_or_insert(glob);
        }
        if outputs.is_empty() {
            hidden_outputs.get_or_insert(glob);
        }
    }
    connected.or(hidden_outputs)
}

/// Attempts in order. Empty when the user set the GPU env vars themselves (one attempt, as-is).
pub fn attempts(display_icd: Option<&'static str>, user_override: bool) -> Vec<Attempt> {
    if user_override {
        return vec![vec![]];
    }
    let mut a = Vec::new();
    if let Some(glob) = display_icd {
        a.push(vec![("WGPU_BACKEND", "vulkan"), ("VK_LOADER_DRIVERS_SELECT", glob)]);
    }
    a.push(vec![("WGPU_BACKEND", "vulkan")]);
    a.push(vec![("WGPU_BACKEND", "gl")]);
    a
}

/// Env vars that mean the user already chose a GPU/driver.
pub const USER_VARS: [&str; 4] = ["WGPU_BACKEND", "VK_DRIVER_FILES", "VK_ICD_FILENAMES", "VK_LOADER_DRIVERS_SELECT"];

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(unix)]
    use std::path::PathBuf;

    /// (card, kernel driver or None, outputs as (name, status)).
    #[cfg(unix)]
    type FakeCard<'a> = (&'a str, Option<&'a str>, &'a [(&'a str, &'a str)]);

    /// Marks `card` as the boot GPU.
    #[cfg(unix)]
    fn boot(root: &Path, card: &str) {
        fs::write(root.join(card).join("device/boot_vga"), "1\n").unwrap();
    }

    /// Fake /sys/class/drm (symlinks: Unix only, like /sys itself).
    #[cfg(unix)]
    fn fake_drm(tag: &str, cards: &[FakeCard]) -> PathBuf {
        // Inside the workspace's target dir rather than /tmp.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/drm-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (card, driver, outputs) in cards {
            let dev = root.join(card).join("device");
            fs::create_dir_all(&dev).unwrap();
            if let Some(d) = driver {
                let target = root.join("drivers").join(d);
                fs::create_dir_all(&target).unwrap();
                symlink(&target, dev.join("driver")).unwrap();
            }
            for (name, status) in *outputs {
                let o = root.join(format!("{card}-{name}"));
                fs::create_dir_all(&o).unwrap();
                fs::write(o.join("status"), format!("{status}\n")).unwrap();
            }
        }
        root
    }

    #[cfg(unix)]
    #[test]
    fn picks_display_gpu() {
        // A desktop: NVIDIA without modesetting (no outputs), Intel iGPU unused, simple-framebuffer.
        let desk = fake_drm(
            "desk",
            &[
                ("card0", Some("simple-framebuffer"), &[("Unknown-1", "connected")]),
                ("card1", Some("nvidia"), &[]),
                ("card2", Some("i915"), &[("DP-1", "disconnected"), ("HDMI-A-1", "disconnected")]),
            ],
        );
        assert_eq!(display_icd(&desk), Some("nvidia*"));
        // Hybrid laptop: panel on Intel, NVIDIA offload GPU with modesetting.
        let laptop = fake_drm(
            "laptop",
            &[("card0", Some("nvidia"), &[("HDMI-A-1", "disconnected")]), ("card1", Some("i915"), &[("eDP-1", "connected")])],
        );
        assert_eq!(display_icd(&laptop), Some("intel*"));
        // The same laptop with a monitor on the NVIDIA's HDMI: both have a connected
        // output; X renders on the boot GPU, the Intel.
        let docked = fake_drm(
            "docked",
            &[
                ("card1", Some("nvidia"), &[("HDMI-A-1", "connected")]),
                ("card2", Some("i915"), &[("eDP-1", "connected"), ("DP-1", "disconnected")]),
            ],
        );
        boot(&docked, "card2");
        assert_eq!(display_icd(&docked), Some("intel*"));
        // No boot GPU marked: the first card by name.
        fs::remove_file(docked.join("card2/device/boot_vga")).unwrap();
        assert_eq!(display_icd(&docked), Some("nvidia*"));
        assert_eq!(display_icd(Path::new("/nonexistent")), None);
        for d in [desk, laptop, docked] {
            fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn attempt_order() {
        let a = attempts(Some("nvidia*"), false);
        assert_eq!(a.len(), 3);
        assert_eq!(a[0], vec![("WGPU_BACKEND", "vulkan"), ("VK_LOADER_DRIVERS_SELECT", "nvidia*")]);
        assert_eq!(a[2], vec![("WGPU_BACKEND", "gl")]);
        assert_eq!(attempts(None, false).len(), 2);
        assert_eq!(attempts(Some("nvidia*"), true), vec![Vec::<(&str, &str)>::new()]);
    }
}
