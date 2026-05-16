/// V4L2 capture provider using direct ioctls (bypasses ffmpeg V4L2 input).
///
/// This provider uses raw V4L2 ioctls to capture frames from a device,
/// avoiding the ffmpeg V4L2 input which has issues with USB capture devices
/// like the Elgato HD60 X.

use log::{debug, error, info};
use ffmpeg_sys_next::{av_frame_unref, AVFrame};
use project_x_types::PoolBuffer;
use std::os::unix::io::RawFd;

use crate::buffer_pool::FramePool;
use crate::VideoCaptureProvider;

/// Raw V4L2 ioctls — structs and ioctl numbers.
///
/// Struct layouts match the kernel <linux/videodev2.h> on Linux x86_64.
/// Ioctl numbers verified against kernel headers on build system.
mod ioctl {
    use std::os::raw::{c_int, c_ulong};

    // ================================================================
    // Struct definitions — match kernel <linux/videodev2.h>
    // ================================================================

    /// v4l2_capability — 104 bytes
    #[repr(C)]
    pub struct v4l2_capability {
        pub driver: [u8; 16],
        pub card: [u8; 32],
        pub bus_info: [u8; 32],
        pub version: u32,
        pub capabilities: u32,
        pub device_caps: u32,
        pub reserved: [u32; 3],
    }

    /// v4l2_format — 208 bytes (type[4] + reserved[4] + fmt union[200])
    #[repr(C)]
    pub struct v4l2_format {
        pub ty: u32,
        pub reserved: u32,
        pub fmt: [u8; 200],
    }

    /// v4l2_pix_format — 48 bytes (embedded at offset 8 inside v4l2_format.fmt[200])
    #[repr(C)]
    pub struct v4l2_pix_format {
        pub width: u32,
        pub height: u32,
        pub pixelformat: u32,
        pub field: u32,
        pub bytesperline: u32,
        pub sizeimage: u32,
        pub colorspace: u32,
        pub priv_: u32,
        pub padding: [u8; 20],
    }

    /// v4l2_requestbuffers — 20 bytes
    #[repr(C)]
    pub struct v4l2_requestbuffers {
        pub count: u32,
        pub ty: u32,
        pub memory: u32,
        pub reserved: [u32; 2],
    }

    /// v4l2_buffer — 88 bytes (matches kernel header on build system)
    /// Layout verified against kernel header field offsets:
    ///   index=0 type=4 bytesused=8 flags=12 field=16 timestamp=24
    ///   memory=60 m.offset=64 length=72
    #[repr(C)]
    pub struct v4l2_buffer {
        pub index: u32,           // 0
        pub ty: u32,              // 4
        pub bytesused: u32,       // 8
        pub flags: u32,           // 12
        pub field: u32,           // 16
        _pad1: [u8; 4],           // 20-23 (alignment for timestamp)
        pub timestamp: v4l2_timestamp, // 24-39
        _reserved_mid: [u8; 20],  // 40-59 (kernel reserved space)
        pub memory: u32,          // 60
        pub offset: u64,          // 64 (union m, first member)
        pub length: u32,          // 72
        pub reserved2: u32,       // 76
        pub reserved: u32,        // 80
        _pad2: [u8; 4],           // 84-87 (trailing padding)
    }

    /// v4l2_timestamp — 16 bytes
    #[repr(C)]
    pub struct v4l2_timestamp {
        pub tv_sec: i64,
        pub tv_usec: i64,
    }

    // ================================================================
    // Standard V4L2 constants
    // ================================================================
    pub const V4L2_CAP_VIDEO_CAPTURE: u32 = 0x00000001;
    pub const V4L2_CAP_STREAMING: u32 = 0x20000000;
    pub const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
    pub const V4L2_MEMORY_MMAP: u32 = 1;
    pub const V4L2_PIX_FMT_YUYV: u32 = 0x56595559; // 'YUYV'
    pub const V4L2_FIELD_NONE: u32 = 0;

    // ================================================================
    // V4L2 ioctl numbers — x86_64 Linux
    // Verified against kernel headers on build system:
    //   VIDIOC_QUERYCAP=0x80685600, VIDIOC_G_FMT=0xC0D05604,
    //   VIDIOC_QUERYBUF=0xC0585609, VIDIOC_STREAMON=0x40045612
    // ================================================================
    pub const VIDIOC_QUERYCAP: u64 = 0x80685600;  // _IOR  ('V', 0,  104)
    pub const VIDIOC_G_FMT: u64  = 0xc0d05604;    // _IOWR ('V', 4,  208)
    pub const VIDIOC_S_FMT: u64  = 0xc0d05605;    // _IOWR ('V', 5,  208)
    pub const VIDIOC_REQBUFS: u64 = 0xc0145608;   // _IOWR ('V', 8,   20)
    pub const VIDIOC_QUERYBUF: u64 = 0xc0585609;  // _IOWR ('V', 9,   88)
    pub const VIDIOC_QBUF: u64   = 0xc058560f;    // _IOWR ('V', 15,  88)
    pub const VIDIOC_DQBUF: u64  = 0xc0585611;    // _IOWR ('V', 17,  88)
    pub const VIDIOC_STREAMON: u64 = 0x40045612;  // _IOW  ('V', 18,   4)
    pub const VIDIOC_STREAMOFF: u64 = 0x40045613; // _IOW  ('V', 19,   4)

    // ================================================================
    // ioctl helper — uses syscall directly to avoid libc variadic-arg issues
    // ================================================================
    /// Perform a V4L2 ioctl using the raw syscall to avoid any libc
    /// variadic-argument promotion issues (ioctl numbers like 0x80685600
    /// have bit-31 set and can be sign-extended if mishandled).
    #[inline]
    pub unsafe fn v4l2_ioctl(fd: c_int, request: c_ulong, arg: *mut libc::c_void) -> i64 {
        libc::syscall(libc::SYS_ioctl, fd, request, arg)
    }
}

use ioctl::*;

/// A V4L2 capture provider using direct ioctls.
pub struct V4l2CaptureProvider {
    fd: RawFd,
    pool: FramePool,
    width: u32,
    height: u32,
    /// Memory-mapped buffers.
    buffers: Vec<BufferMapping>,
    /// Frame counter for debug output.
    frame_count: std::cell::Cell<u64>,
}

struct BufferMapping {
    addr: *mut u8,
    length: usize,
}

impl Drop for V4l2CaptureProvider {
    fn drop(&mut self) {
        unsafe {
            for buf in &self.buffers {
                libc::munmap(buf.addr as *mut libc::c_void, buf.length);
            }
            libc::close(self.fd);
        }
    }
}

impl V4l2CaptureProvider {
    /// Create a new V4L2 capture provider.
    pub fn new(device_path: &str, pool: FramePool) -> Result<Self, String> {
        eprintln!("V4L2CaptureProvider::new called for {}", device_path);
        info!("Opening V4L2 device: {}", device_path);

        // Open device with O_NONBLOCK (some V4L2 drivers require it) + O_CLOEXEC
        let c_path = std::ffi::CString::new(device_path).map_err(|_| "Invalid device path")?;
        let fd = unsafe {
            libc::open(c_path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC)
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            eprintln!("Failed to open '{}': {}", device_path, err);
            return Err(format!("Failed to open '{}': {}", device_path, err));
        }
        eprintln!("Device opened, fd={}", fd);

        // Query capabilities — use syscall-based ioctl to avoid libc variadic-arg issues
        let mut caps: v4l2_capability = unsafe { std::mem::zeroed() };
        if unsafe { v4l2_ioctl(fd, VIDIOC_QUERYCAP, &mut caps as *mut _ as *mut libc::c_void) } < 0 {
            let err = std::io::Error::last_os_error();
            eprintln!("Failed to query caps (ioctl 0x{:08X}): {}", VIDIOC_QUERYCAP, err);
            unsafe { libc::close(fd) };
            return Err(format!("Failed to query device capabilities: {}", err));
        }
        eprintln!(
            "Caps queried: {} (caps=0x{:08X}, device_caps=0x{:08X})",
            String::from_utf8_lossy(&caps.card).trim_matches('\0'),
            caps.capabilities,
            caps.device_caps,
        );

        // Verify this is a capture device
        let caps_flags = if caps.device_caps != 0 { caps.device_caps } else { caps.capabilities };
        if caps_flags & V4L2_CAP_VIDEO_CAPTURE == 0 {
            unsafe { libc::close(fd) };
            return Err("Device does not support video capture".to_string());
        }
        // Note: V4L2_CAP_STREAMING is not checked — many modern V4L2 drivers
        // (especially USB capture cards) don't set it even though they support
        // streaming I/O. The VIDIOC_STREAMON ioctl below will fail if unsupported.

        let card = String::from_utf8_lossy(&caps.card).trim_matches('\0').to_string();
        info!("Device: {}", card);

        // Set format
        let mut fmt: v4l2_format = unsafe { std::mem::zeroed() };
        fmt.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        let pix = unsafe { &mut *(fmt.fmt.as_mut_ptr() as *mut v4l2_pix_format) };
        pix.width = 1920;
        pix.height = 1080;
        pix.pixelformat = V4L2_PIX_FMT_YUYV;
        pix.field = V4L2_FIELD_NONE;

        eprintln!("Setting format to YUYV 1920x1080");
        if unsafe { v4l2_ioctl(fd, VIDIOC_S_FMT, &mut fmt as *mut _ as *mut libc::c_void) } < 0 {
            let err = std::io::Error::last_os_error();
            eprintln!("Failed to set format: {}", err);
            unsafe { libc::close(fd) };
            return Err(format!("Failed to set format: {}", err));
        }
        eprintln!("Format set successfully");
        eprintln!("V4L2 init: requesting buffers...");

        // Read back the actual format the driver accepted
        let mut fmt_rb: v4l2_format = unsafe { std::mem::zeroed() };
        fmt_rb.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        let actual_pix = unsafe { &mut *(fmt_rb.fmt.as_mut_ptr() as *mut v4l2_pix_format) };
        if unsafe { v4l2_ioctl(fd, VIDIOC_G_FMT, &mut fmt_rb as *mut _ as *mut libc::c_void) } >= 0 {
            eprintln!(
                "V4L2 init: driver accepted format: {}x{} fmt=0x{:08X}",
                actual_pix.width, actual_pix.height, actual_pix.pixelformat
            );
        }

        // Request buffers
        let mut req: v4l2_requestbuffers = unsafe { std::mem::zeroed() };
        req.count = 4;
        req.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        req.memory = V4L2_MEMORY_MMAP;

        if unsafe { v4l2_ioctl(fd, VIDIOC_REQBUFS, &mut req as *mut _ as *mut libc::c_void) } < 0 {
            let err = std::io::Error::last_os_error();
            eprintln!("Failed to request buffers: {}", err);
            unsafe { libc::close(fd) };
            return Err(format!("Failed to request buffers: {}", err));
        }

        eprintln!("V4L2 init: requested {} buffers (got {})", 4, req.count);

        // Map buffers
        let mut buffers = Vec::with_capacity(req.count as usize);
        for i in 0..req.count {
            let mut buf: v4l2_buffer = unsafe { std::mem::zeroed() };
            buf.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            buf.index = i;
            buf.memory = V4L2_MEMORY_MMAP;

            if unsafe {
                v4l2_ioctl(fd, VIDIOC_QUERYBUF, &mut buf as *mut _ as *mut libc::c_void)
            } < 0
            {
                let err = std::io::Error::last_os_error();
                eprintln!("Failed to query buffer {}: {}", i, err);
                unsafe { libc::close(fd) };
                return Err(format!("Failed to query buffer {}: {}", i, err));
            }

            let addr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    buf.length as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd,
                    buf.offset as libc::off_t,
                )
            };

            if addr == libc::MAP_FAILED {
                unsafe { libc::close(fd) };
                return Err(format!("Failed to mmap buffer {}", i));
            }

            buffers.push(BufferMapping {
                addr: addr as *mut u8,
                length: buf.length as usize,
            });

            eprintln!("V4L2 init: buffer {} mapped: {:p} ({} bytes)", i, addr, buf.length);
        }

        // Queue buffers
        for i in 0..req.count {
            let mut buf: v4l2_buffer = unsafe { std::mem::zeroed() };
            buf.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            buf.index = i;
            buf.memory = V4L2_MEMORY_MMAP;

            if unsafe {
                v4l2_ioctl(fd, VIDIOC_QBUF, &mut buf as *mut _ as *mut libc::c_void)
            } < 0
            {
                let err = std::io::Error::last_os_error();
                eprintln!("Failed to queue buffer {}: {}", i, err);
                unsafe { libc::close(fd) };
                return Err(format!("Failed to queue buffer {}: {}", i, err));
            }
        }
        eprintln!("V4L2 init: all buffers queued");

        // Start streaming
        let type_val: u32 = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        if unsafe {
            v4l2_ioctl(fd, VIDIOC_STREAMON, &type_val as *const _ as *mut libc::c_void)
        } < 0
        {
            let err = std::io::Error::last_os_error();
            eprintln!("Failed to start streaming: {}", err);
            unsafe { libc::close(fd) };
            return Err(format!("Failed to start streaming: {}", err));
        }

        eprintln!("V4L2 init: streaming started, ready to capture");

        Ok(Self {
            fd,
            pool,
            width: pix.width,
            height: pix.height,
            buffers,
            frame_count: std::cell::Cell::new(0),
        })
    }

    /// Wait for and dequeue a buffer.
    fn dqbuf(&self) -> Result<usize, String> {
        let mut buf: v4l2_buffer = unsafe { std::mem::zeroed() };
        buf.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        buf.memory = V4L2_MEMORY_MMAP;

        loop {
            let ret = unsafe { v4l2_ioctl(self.fd, VIDIOC_DQBUF, &mut buf as *mut _ as *mut libc::c_void) };
            if ret == 0 {
                return Ok(buf.index as usize);
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock {
                // No buffer available, wait
                let mut timeout: libc::timeval = libc::timeval {
                    tv_sec: 0,
                    tv_usec: 100_000, // 100ms
                };
                unsafe {
                    libc::select(
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        &mut timeout,
                    )
                };
            } else {
                return Err(format!("Failed to dequeue buffer: {} (errno={})", err, err.raw_os_error().unwrap_or(-1)));
            }
        }
    }

    /// Re-queue a buffer.
    fn qbuf(&self, index: usize) -> Result<(), String> {
        let mut buf: v4l2_buffer = unsafe { std::mem::zeroed() };
        buf.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        buf.index = index as u32;
        buf.memory = V4L2_MEMORY_MMAP;

        if unsafe { v4l2_ioctl(self.fd, VIDIOC_QBUF, &mut buf as *mut _ as *mut libc::c_void) } < 0 {
            return Err(format!("Failed to re-queue buffer {}", index));
        }
        Ok(())
    }
}

impl VideoCaptureProvider for V4l2CaptureProvider {
    fn next_frame(&mut self) -> Result<Option<PoolBuffer>, crate::ffmpeg::Error> {
        let count = self.frame_count.get();
        self.frame_count.set(count + 1);

        // Dequeue a buffer
        let buf_idx = match self.dqbuf() {
            Ok(idx) => idx,
            Err(e) => {
                eprintln!("V4L2 dqbuf error on frame {}: {}", count, e);
                error!("V4L2 dequeue error: {}", e);
                return Err(ffmpeg_next::Error::Unknown);
            }
        };

        let buf = &self.buffers[buf_idx];
        let data = unsafe { std::slice::from_raw_parts(buf.addr, buf.length) };

        if count < 5 || count % 60 == 0 {
            eprintln!("V4L2 frame {}: captured {} bytes buf_idx={} ({}x{})", count, data.len(), buf_idx, self.width, self.height);
        }

        debug!(
            "Captured YUYV frame: {} bytes ({}x{})",
            data.len(),
            self.width,
            self.height,
        );

        // Allocate a buffer from the pool
        let mut pool_buf = self.pool.acquire();
        let video = pool_buf.as_mut_video();
        // Clear any existing buffers before re-allocating. The Video frames
        // in the pool are reused via move semantics (never dropped), so we
        // must explicitly free old FFmpeg buffers via av_frame_unref to
        // prevent memory leaks (~4MB/frame would accumulate over time).
        unsafe {
            let raw_ptr = video.as_ptr() as *mut AVFrame;
            av_frame_unref(raw_ptr);
            video.alloc(
                ffmpeg_next::format::pixel::Pixel::YUYV422,
                self.width,
                self.height,
            );
        }

        // Copy YUYV data into the frame
        let yuyv_plane = video.data_mut(0);
        let copy_len = std::cmp::min(data.len(), yuyv_plane.len());
        yuyv_plane[..copy_len].copy_from_slice(&data[..copy_len]);

        // Re-queue the buffer
        if let Err(e) = self.qbuf(buf_idx) {
            eprintln!("V4L2 qbuf error on frame {}: {}", count, e);
            error!("Failed to re-queue buffer: {}", e);
        }

        Ok(Some(pool_buf))
    }
}
