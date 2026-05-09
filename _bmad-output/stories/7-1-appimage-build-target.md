# Story 7.1: AppImage Build Target

## Story
**ID:** 7.1
**Key:** 7-1-appimage-build-target
**Title:** AppImage Build Target
**Status:** pending

**Description:**
Add a `make appimage` target to the Makefile that produces a self-contained AppImage executable. The AppImage bundles the compiled binary and all shared library dependencies (GTK4, FFmpeg, wgpu/Vulkan, etc.) into a single `.AppImage` file that can be copied to any Linux machine and run without installing additional packages.

The build happens inside the existing container (which has all build dependencies), then uses `linuxdeploy` and plugins to bundle the runtime dependencies.

## Acceptance Criteria
- [ ] **AC-1:** `make appimage` produces `project-x-x86_64.AppImage` in the project root
- [ ] **AC-2:** AppImage is a valid ELF executable (can be run with `./project-x-x86_64.AppImage`)
- [ ] **AC-3:** AppImage contains the `project-x` binary and all required .so dependencies
- [ ] **AC-4:** `ldd project-x` (inside AppImage) shows no missing libraries
- [ ] **AC-5:** AppImage version matches Cargo.toml package version
- [ ] **AC-6:** AppImage icon set (optional, nice-to-have)
- [ ] **AC-7:** AppImage runs on a clean Docker container (no pre-installed GTK/FFmpeg) — verified by running AppImage in a fresh Ubuntu/Debian container

## Tasks/Subtasks

### 1. Install AppImage Build Tools
- [ ] Add `linuxdeploy`, `linuxdeploy-plugin-gtk`, `linuxdeploy-plugin-appimage` to Dockerfile
- [ ] Download from GitHub releases (use pinned versions)
- [ ] Place in `/usr/local/bin/` or project-local `tools/` directory
- [ ] Verify `linuxdeploy --version` works in container

### 2. AppImage Build Script
- [ ] Create `scripts/build-appimage.sh`
- [ ] Step 1: `cargo build --release --bin project-x`
- [ ] Step 2: Copy binary to staging directory (`_appimage/`)
- [ ] Step 3: Create `.desktop` file for AppImage metadata
- [ ] Step 4: Create AppIcon (optional — use a placeholder or existing icon)
- [ ] Step 5: Run `linuxdeploy` with GTK plugin to bundle dependencies
  ```bash
  linuxdeploy \
    --appdir AppDir \
    --executable AppDir/usr/bin/project-x \
    --desktop-file AppDir/project-x.desktop \
    --icon-file AppDir/usr/share/icons/hicolor/256x256/apps/project-x.png \
    --plugin gtk \
    --output appimage
  ```

### 3. Makefile Integration
- [ ] Add `appimage` target to `Makefile`:
  ```makefile
  appimage:
  	bash scripts/build-appimage.sh
  ```
- [ ] Add `clean-appimage` target:
  ```makefile
  clean-appimage:
  	rm -rf _appimage/ project-x-x86_64.AppImage
  ```
- [ ] Add `dist` target (builds both binary and AppImage):
  ```makefile
  dist: build appimage
  ```

### 4. Version Management
- [ ] AppImage filename includes version: `project-x-<version>-x86_64.AppImage`
- [ ] Version extracted from `Cargo.toml` package version
- [ ] Use `cargo pkgid` or `grep` to read version from Cargo.toml

### 5. Runtime Dependency Bundle
- [ ] linuxdeploy-gtk plugin bundles: GTK4, GDK4, GLib, Pango, Cairo, ATK
- [ ] FFmpeg runtime libs bundled: libavcodec, libavformat, libavutil, libswscale
- [ ] wgpu/Vulkan runtime libs bundled: libvulkan*, libdrm*, libgbm*
- [ ] Verify all dependencies are included via `ldd` inside AppImage

### 6. Testing
- [ ] Build AppImage in container: `make appimage`
- [ ] Run AppImage in container: `./project-x-x86_64.AppImage --version`
- [ ] Verify binary exists and is executable
- [ ] Verify `ldd` shows no missing libs
- [ ] Test in clean Ubuntu container (no GTK/FFmpeg installed)

## Dev Notes

### linuxdeploy Plugins
| Plugin | Purpose |
|--------|---------|
| `linuxdeploy-plugin-gtk` | Bundles GTK4 runtime dependencies |
| `linuxdeploy-plugin-appimage` | Creates the AppImage container |
| `linuxdeploy-plugin-qt` | (optional) If Qt dependencies arise later |

### AppImage Structure
```
AppDir/
├── usr/
│   ├── bin/
│   │   └── project-x          # compiled binary
│   └── lib/
│       ├── libgtk-4.so.1      # GTK4 runtime
│       ├── libgdk-4.so.1      # GDK4 runtime
│       ├── libavcodec.so.61   # FFmpeg runtime
│       ├── libswscale.so.6    # swscale runtime
│       └── ...                # all other .so deps
├── project-x.desktop          # desktop file
└── project-x.png              # icon (optional)
```

### Known Issues
- **Vulkan drivers:** Vulkan driver .so files (e.g., `libvulkan_radeon.so`) are GPU-driver-specific and CANNOT be bundled. The target machine must have Vulkan drivers installed. For a monitoring display on a specific machine, this is usually acceptable. If not, fall back to OpenGL rendering.
- **FUSE:** Some distros require FUSE for AppImage execution. linuxdeploy can produce "standalone" AppImages that extract to temp directory instead (use `--appimage-extract-and-run` or set `APPIMAGE_EXTRACT_AND_RUN=1`).

### References
- [linuxdeploy documentation](https://github.com/linuxdeploy/linuxdeploy)
- [AppImage documentation](https://docs.appimage.org/)
- [linuxdeploy-plugin-gtk](https://github.com/linuxdeploy/linuxdeploy-plugin-gtk)
