// Test guest for the SPICE driver: PID 1 of a tiny Linux VM. It shows a known
// picture, sets a hardware cursor, moves it like a desktop would, and prints
// every input event it receives on the serial port. No libraries.
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysmacros.h>
#include <unistd.h>
#include <drm/drm.h>
#include <drm/drm_mode.h>

static void load(const char *name) {
    char path[64];
    snprintf(path, sizeof path, "/mod/%s", name);
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return;
    if (syscall(SYS_finit_module, fd, "", 4 /* compressed file */) && errno != EEXIST)
        printf("module %s: %s\n", name, strerror(errno));
    close(fd);
}

static uint32_t *dumb(int fd, uint32_t w, uint32_t h, uint32_t *handle, uint32_t *pitch) {
    struct drm_mode_create_dumb c = {.width = w, .height = h, .bpp = 32};
    if (ioctl(fd, DRM_IOCTL_MODE_CREATE_DUMB, &c)) { perror("dumb"); return 0; }
    struct drm_mode_map_dumb m = {.handle = c.handle};
    if (ioctl(fd, DRM_IOCTL_MODE_MAP_DUMB, &m)) { perror("map"); return 0; }
    *handle = c.handle;
    *pitch = c.pitch;
    void *p = mmap(0, c.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, m.offset);
    return p == MAP_FAILED ? 0 : p;
}

int main(void) {
    mount("dev", "/dev", "devtmpfs", 0, "");
    mkdir("/proc", 0755); mkdir("/sys", 0755);
    mount("proc", "/proc", "proc", 0, ""); mount("sys", "/sys", "sysfs", 0, "");
    setvbuf(stdout, 0, _IOLBF, 0);
    const char *mods[] = {"drm_exec", "ttm", "drm_ttm_helper", "virtio_dma_buf", "qxl", "virtio-gpu"};
    for (int i = 0; i < 6; i++) load(mods[i]);
    int fd = -1;
    for (int i = 0; i < 50 && fd < 0; i++) { fd = open("/dev/dri/card0", O_RDWR); if (fd < 0) fd = open("/dev/dri/card1", O_RDWR); if (fd < 0) usleep(100000); }
    if (fd < 0) { printf("no card\n"); for (;;) pause(); }
    uint32_t crtcs[8], conns[16];
    struct drm_mode_card_res res = {.crtc_id_ptr = (uintptr_t)crtcs, .connector_id_ptr = (uintptr_t)conns, .count_crtcs = 8, .count_connectors = 16};
    if (ioctl(fd, DRM_IOCTL_MODE_GETRESOURCES, &res)) perror("res");
    static struct drm_mode_modeinfo modes[128];
    struct drm_mode_get_connector con = {.connector_id = conns[0]};
    ioctl(fd, DRM_IOCTL_MODE_GETCONNECTOR, &con);
    con = (struct drm_mode_get_connector){.connector_id = conns[0], .count_modes = con.count_modes > 128 ? 128 : con.count_modes, .modes_ptr = (uintptr_t)modes};
    if (ioctl(fd, DRM_IOCTL_MODE_GETCONNECTOR, &con)) perror("conn");
    struct drm_mode_modeinfo mode = modes[0];
    for (unsigned i = 0; i < con.count_modes; i++)
        if (modes[i].hdisplay == 1024 && modes[i].vdisplay == 768) mode = modes[i];
    int w = mode.hdisplay, h = mode.vdisplay;
    uint32_t handle, pitch;
    uint32_t *px = dumb(fd, w, h, &handle, &pitch);
    // Known picture: red ramps left to right, green top to bottom, blue 64.
    for (int y = 0; y < h; y++)
        for (int x = 0; x < w; x++)
            px[y * pitch / 4 + x] = ((x * 255 / (w - 1)) << 16) | ((y * 255 / (h - 1)) << 8) | 64;
    struct drm_mode_fb_cmd fb = {.width = w, .height = h, .pitch = pitch, .bpp = 32, .depth = 24, .handle = handle};
    if (ioctl(fd, DRM_IOCTL_MODE_ADDFB, &fb)) perror("addfb");
    struct drm_mode_crtc crtc = {.crtc_id = crtcs[0], .fb_id = fb.fb_id, .set_connectors_ptr = (uintptr_t)conns, .count_connectors = 1, .mode = mode, .mode_valid = 1};
    if (ioctl(fd, DRM_IOCTL_MODE_SETCRTC, &crtc)) perror("setcrtc");
    struct drm_mode_fb_dirty_cmd dirty = {.fb_id = fb.fb_id};
    ioctl(fd, DRM_IOCTL_MODE_DIRTYFB, &dirty);
    // Cursor: a 16x16 solid magenta square, hot spot 0,0, in a 64x64 image.
    uint32_t ch, cp;
    uint32_t *cpx = dumb(fd, 64, 64, &ch, &cp);
    memset(cpx, 0, 64 * cp);
    for (int y = 0; y < 16; y++) for (int x = 0; x < 16; x++) cpx[y * cp / 4 + x] = 0xffff00ff;
    int cx = 300, cy = 200;
    struct drm_mode_cursor2 cur = {.flags = DRM_MODE_CURSOR_BO | DRM_MODE_CURSOR_MOVE, .crtc_id = crtcs[0], .x = cx, .y = cy, .width = 64, .height = 64, .handle = ch};
    if (ioctl(fd, DRM_IOCTL_MODE_CURSOR2, &cur)) perror("cursor");
    printf("READY %dx%d\n", w, h);
    // USB devices appear a moment after boot, so look for new ones while idle.
    struct pollfd p[16]; int ids[16], n = 0;
    for (;;) {
        for (int i = 0; i < 16 && n < 16; i++) {
            int known = 0;
            for (int k = 0; k < n; k++) known |= ids[k] == i;
            if (known) continue;
            char path[32], name[80] = "";
            snprintf(path, sizeof path, "/dev/input/event%d", i);
            int e = open(path, O_RDONLY | O_NONBLOCK);
            if (e < 0) continue;
            ioctl(e, EVIOCGNAME(80), name);
            printf("INPUT %d %s\n", i, name);
            ids[n] = i; p[n].fd = e; p[n++].events = POLLIN;
        }
        if (poll(p, n, 200) <= 0) continue;
        int moved = 0;
        for (int i = 0; i < n; i++) {
            struct input_event ev;
            while (read(p[i].fd, &ev, sizeof ev) == sizeof ev) {
                if (ev.type == EV_KEY) printf("KEY %d %d\n", ev.code, ev.value);
                else if (ev.type == EV_REL) {
                    printf("REL %d %d\n", ev.code, ev.value);
                    if (ev.code == REL_X) { cx += ev.value; moved = 1; }
                    if (ev.code == REL_Y) { cy += ev.value; moved = 1; }
                } else if (ev.type == EV_ABS) {
                    printf("ABS %d %d\n", ev.code, ev.value);
                    if (ev.code == ABS_X) { cx = ev.value * w / 32768; moved = 1; }
                    if (ev.code == ABS_Y) { cy = ev.value * h / 32768; moved = 1; }
                }
            }
        }
        if (moved) {
            if (cx < 0) cx = 0; if (cy < 0) cy = 0;
            if (cx >= w) cx = w - 1; if (cy >= h) cy = h - 1;
            cur.flags = DRM_MODE_CURSOR_MOVE; cur.x = cx; cur.y = cy;
            ioctl(fd, DRM_IOCTL_MODE_CURSOR2, &cur);
        }
    }
}
