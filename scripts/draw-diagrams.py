#!/usr/bin/env python3
"""Draws the pictures in docs/architecture.md: assets/diagram-*.svg.

Run it from anywhere after changing a diagram below; it needs only Python.
"""
import pathlib
import re

ASSETS = pathlib.Path(__file__).resolve().parent.parent / "assets"

CSS = """text{font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,"Noto Sans",Helvetica,Arial,sans-serif;fill:#E2E8F0}
.bg{fill:#0F172A}.panel{fill:#162032;stroke:#2B3A52}.card{fill:#1E293B;stroke:#334155}.tick{fill:#2DD4BF}.tick2{fill:#FBBF24}.tick3{fill:#38BDF8}
.win{fill:#0B1220}.edge{fill:none;stroke:#2DD4BF;stroke-width:2}.bar{fill:#1E293B}.pill{fill:#0F172A;stroke:#FBBF24;stroke-width:1.5}
.good{fill:#0F3D3E;stroke:#2DD4BF;stroke-width:1.5}.blue{fill:#12344D;stroke:#38BDF8;stroke-width:1.5}.slow{fill:#3B2A14;stroke:#F59E0B;stroke-width:1.5}
.h1{font-size:25px;font-weight:700}.h2{font-size:19px;font-weight:650}.h3{font-size:16px;font-weight:650}.sub{font-size:14px;fill:#B3C0D3}
.lab{font-size:13px;font-weight:700;letter-spacing:1.4px;fill:#94A3B8}.teal{font-size:15px;font-weight:650;fill:#5EEAD4}.amb{font-size:16px;font-weight:650;fill:#FCD34D}
.pic{fill:none;stroke:#2DD4BF;stroke-width:3}.inp{fill:none;stroke:#FBBF24;stroke-width:3;stroke-dasharray:2 8;stroke-linecap:round}.cmd{fill:none;stroke:#38BDF8;stroke-width:3}"""


class Drawing:
    def __init__(self, name, title, description, height):
        self.name, self.title, self.description, self.height = name, title, description, height
        self.parts = []
        self.box(0, 0, 1200, height, "bg", 24)
        self.text(40, 54, title, "h1")

    def text(self, x, y, words, style="", anchor="start"):
        self.parts.append(f'<text x="{x}" y="{y}" class="{style}" text-anchor="{anchor}">{words}</text>')

    def box(self, x, y, w, h, style, radius=14):
        self.parts.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{radius}" class="{style}"/>')

    def panel(self, x, y, w, h, label):
        self.box(x, y, w, h, "panel", 20)
        self.text(x + 20, y + 34, label.upper(), "lab")

    def card(self, x, y, w, title, *lines, style="card", tick=None, size="h3"):
        h = 38 + 20 * len(lines)
        self.box(x, y, w, h, style, 12)
        if tick:
            self.box(x, y + 12, 5, h - 24, tick, 2)
        self.text(x + 18, y + 25, title, size)
        for i, line in enumerate(lines):
            self.text(x + 18, y + 45 + 20 * i, line, "sub")
        return y + h / 2

    def line(self, path, style="pic", arrow=True):
        end = f' marker-end="url(#{style})"' if arrow else ""
        self.parts.append(f'<path d="{path}" class="{style}"{end}/>')

    def curve(self, x1, y1, x2, y2, style="pic", arrow=True):
        m = (x1 + x2) / 2
        self.line(f"M{x1} {y1} C{m} {y1} {m} {y2} {x2} {y2}", style, arrow)

    def cat(self, file, x, y, size):
        art = (ASSETS / file).read_text()
        p = file.split(".")[0].replace("cat-", "") + "-"
        art = re.sub(r"<title>.*?</title>|<!--.*?-->", "", art, flags=re.S)
        art = re.sub(r'\bid="([^"]+)"', rf'id="{p}\1"', art)
        art = re.sub(r"url\(#([^)]+)\)", rf"url(#{p}\1)", art)
        art = re.sub(r'href="#([^"]+)"', rf'href="#{p}\1"', art)
        frame = f'<svg x="{x}" y="{y}" width="{size}" height="{size}" viewBox="0 0 128 128">'
        self.parts.append(re.sub(r"<svg [^>]*>", frame, art, count=1).strip())

    def window(self, x, y, w, h, caption):
        self.box(x, y, w, h, "win", 12)
        self.box(x, y, w, 26, "bar", 12)
        self.box(x, y + 14, w, 12, "bar", 0)
        self.box(x, y, w, h, "edge", 12)
        self.cat("pouncelot.svg", x + w / 2 - 48, y + 42, 96)
        self.text(x + w / 2, y + h - 16, caption, "sub", "middle")

    def save(self):
        markers = "".join(
            f'<marker id="{i}" viewBox="0 0 10 10" refX="7" refY="5" markerWidth="5" markerHeight="5" orient="auto">'
            f'<path d="M0 0 L10 5 L0 10Z" fill="{c}"/></marker>'
            for i, c in (("pic", "#2DD4BF"), ("inp", "#FBBF24"), ("cmd", "#38BDF8"))
        )
        (ASSETS / f"diagram-{self.name}.svg").write_text(
            f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 {self.height}" role="img" aria-labelledby="t d">\n'
            f'<title id="t">{self.title}</title>\n<desc id="d">{self.description}</desc>\n'
            f"<style>{CSS}</style>\n<defs>{markers}</defs>\n" + "\n".join(self.parts) + "\n</svg>\n"
        )


def overview():
    d = Drawing("overview", "From another computer to your window",
                "Pictures from a capture card, VNC, GameStream, SPICE, Incus or Windows Remote Desktop go to the capture thread, which hands the "
                "newest one to the window. Keyboard and mouse go from the window back to the source.", 680)
    d.panel(28, 84, 320, 472, "Your other computers")
    d.panel(462, 84, 300, 472, "Capture thread")
    d.panel(876, 84, 296, 472, "Window")
    sources = [("Capture card", "picture over USB, Linux only"), ("VNC", "and a Mac’s Screen Sharing"),
               ("GameStream", "a PC that runs Sunshine"), ("SPICE and Incus", "virtual machines"), ("RDP", "Windows Remote Desktop")]
    for i, (name, what) in enumerate(sources):
        y = 134 + i * 83
        d.box(48, y, 280, 72, "card")
        d.box(48, y + 15, 5, 42, "tick", 2)
        d.text(72, y + 31, name, "h2")
        d.text(72, y + 55, what, "sub")
        d.line(f"M328 {y + 36} C400 {y + 36} 390 300 454 300", arrow=i == 0)
    d.cat("cat-link.svg", 482, 136, 84)
    d.text(582, 172, "Link", "h2")
    d.text(582, 196, "makes the connection", "sub")
    d.card(482, 240, 260, "Connect", "to the source you are watching")
    d.card(482, 310, 260, "Receive or decode", "the picture")
    d.card(482, 380, 260, "Prepare", "for the graphics card")
    d.cat("cat-emma.svg", 482, 464, 72)
    d.text(570, 488, "Emma", "h2")
    d.text(570, 509, "network lost? tries", "sub")
    d.text(570, 527, "again until it is back", "sub")
    d.line("M762 300 H868")
    d.text(818, 264, "newest", "teal", "middle")
    d.text(818, 282, "picture", "teal", "middle")
    d.window(896, 136, 256, 184, "Woodsy shows it to you")
    d.card(896, 336, 256, "Draw", "on the graphics card")
    d.card(896, 406, 256, "Lay on top", "menus, settings, messages")
    d.card(896, 476, 256, "Listen", "to your keyboard and mouse")
    d.line("M1024 560 V596 Q1024 614 1006 614 H206 Q188 614 188 596 V566", "inp")
    d.box(410, 592, 404, 44, "pill", 22)
    d.text(612, 620, "keyboard and mouse, while you are in control", "amb", "middle")
    d.save()


def threads():
    d = Drawing("threads", "Who does what: the threads",
                "The source drivers, the capture thread and the main thread run side by side. The capture thread hands the "
                "newest picture to the main thread; the main thread sends commands back. Helpers do everything slow.", 680)
    d.panel(28, 84, 350, 356, "Source, one at a time")
    y = [d.card(48, 132, 310, "Capture card", "V4L2, read by the capture thread itself", tick="tick"),
         d.card(48, 206, 310, "VNC or RDP thread", "vnc-rs or IronRDP", tick="tick"),
         d.card(48, 280, 310, "SPICE thread", "GLib; Incus comes in through a bridge", tick="tick"),
         d.card(48, 354, 310, "GameStream threads", "moonlight-common-c", tick="tick")]
    for i, cy in enumerate(y):
        d.curve(358, cy, 472, 262, arrow=i == 0)
    d.panel(480, 84, 270, 356, "Capture thread")
    d.card(500, 132, 230, "Starts the source", "reconnects network ones", style="blue")
    d.card(500, 206, 230, "Decodes and prepares", "FFmpeg, buffer pools", style="blue")
    d.card(500, 280, 230, "Replaces old pictures", "never queues, never blocks", style="blue")
    d.text(500, 378, "Slow steps are fine here:", "sub")
    d.text(500, 398, "the window keeps going.", "sub")
    d.panel(902, 84, 270, 356, "Main thread")
    d.card(922, 132, 230, "winit", "window, keyboard, mouse", style="good")
    d.card(922, 206, 230, "wgpu", "draws the picture", style="good")
    d.card(922, 280, 230, "egui", "menus and settings", style="good")
    d.text(922, 378, "Nothing slow is allowed", "sub")
    d.text(922, 398, "here: no disk, no network.", "sub")
    d.line("M750 236 H894")
    d.text(822, 202, "newest picture", "teal", "middle")
    d.text(822, 222, "room for just 1", "sub", "middle")
    d.line("M902 316 H758", "cmd")
    d.text(826, 344, "switch source,", "sub", "middle")
    d.text(826, 362, "start an app", "sub", "middle")
    d.panel(28, 464, 1144, 188, "Helpers, each on its own thread")
    helpers = [("Device monitor", "notices capture cards", "plugged in or out"), ("Settings and state", "saves files and", "notices changes"),
               ("CH9329 worker", "types and clicks over", "the serial port"), ("Sound", "decodes Opus and", "plays through cpal"),
               ("Questions", "is it online? which", "Incus machines exist?")]
    for i, (name, a, b) in enumerate(helpers):
        d.card(48 + i * 222, 514, 212, name, a, b, tick="tick3")
    d.text(48, 628, "They report back through channels. The main thread looks for news on every round and never waits for it.", "sub")
    d.save()


def picture():
    d = Drawing("picture", "The path of a picture",
                "GameStream and NV12 or YUYV cards deliver separate brightness and colour, converted to RGB by a shader. "
                "VNC, SPICE, Incus, RDP and other card formats arrive as RGBA. Both wait in a slot for one picture.", 620)
    for x, name in ((40, "Comes in as"), (440, "Becomes"), (790, "On the graphics card")):
        d.text(x, 104, name.upper(), "lab")
    rows = [("GameStream", "H.264, HEVC or AV1", "FFmpeg", "decodes", 210), ("Card with NV12", "already in the right shape", "", "", 210),
            ("Card with YUYV", "colour mixed in", "split apart", "", 210), ("VNC, SPICE, Incus, RDP", "full colour", "", "", 455),
            ("Card with anything else", "the slow way round", "swscale,", "on the processor", 455)]
    for i, (name, what, how, how2, target) in enumerate(rows):
        y = 124 + i * 80 + (45 if i > 2 else 0)
        cy = d.card(40, y, 240, name, what, style="slow" if i == 4 else "card", tick="tick2" if i == 4 else "tick")
        d.curve(280, cy, 432, target, arrow=i in (1, 3))
        if how:
            d.text(292, cy - 26 if i == 0 else cy + 20, how, "sub")
        if how2:
            d.text(292, cy - 8 if i == 0 else cy + 38, how2, "sub")
    d.card(440, 171, 190, "Y + UV", "brightness and", "colour apart", style="good")
    d.card(440, 416, 190, "RGBA8", "every pixel", "complete", style="blue")
    d.box(676, 124, 72, 402, "pill", 20)
    d.text(712, 226, "newest", "amb", "middle")
    d.text(712, 248, "one", "amb", "middle")
    d.text(712, 318, "room", "sub", "middle")
    d.text(712, 338, "for 1", "sub", "middle")
    d.text(712, 400, "unread?", "sub", "middle")
    d.text(712, 420, "gets", "sub", "middle")
    d.text(712, 440, "replaced", "sub", "middle")
    d.line("M630 210 H668")
    d.line("M630 455 H668")
    d.line("M748 210 H782")
    d.line("M748 455 H782")
    d.card(790, 132, 160, "2 textures", "R8 and Rg8", style="good")
    d.card(790, 224, 160, "Shader", "YUV to RGB", style="good")
    d.line("M870 190 V216")
    d.card(790, 426, 160, "1 texture", "Rgba8Unorm", style="blue")
    d.curve(950, 253, 984, 300)
    d.curve(950, 455, 984, 370)
    d.window(992, 236, 180, 200, "menus on top")
    d.text(40, 592, "Teal is the usual way for video. Orange costs processor time, so it is only used when a card offers nothing better.", "sub")
    d.save()


def control():
    d = Drawing("control", "The path of a key press",
                "Your keys go from the window to an input sink and from there, depending on the source, through the CH9329 "
                "worker, the VNC, SPICE or RDP thread or moonlight-common-c to the other computer.", 610)
    d.panel(28, 84, 250, 356, "You")
    d.text(48, 152, "Hold Right Ctrl", "h2")
    d.text(48, 176, "to take control", "sub")
    d.text(48, 226, "Type, move, click", "h2")
    d.text(48, 250, "as if you sat there", "sub")
    d.text(48, 300, "Hold Right Ctrl again", "h2")
    d.text(48, 324, "to come back", "sub")
    d.panel(342, 84, 230, 356, "Window")
    d.window(362, 132, 190, 184, "collects your input")
    d.text(362, 350, "Skips the capture thread,", "sub")
    d.text(362, 370, "so a slow picture does not", "sub")
    d.text(362, 390, "hold back your typing.", "sub")
    d.line("M278 262 H334", "inp")
    ways = [("Ch9329Sink", "worker, serial port, adapter", "a PC on a capture card"), ("RemoteSink", "VNC thread, sends characters", "a VNC server"),
            ("RemoteSink", "SPICE or RDP thread, key positions", "a VM or a Windows PC"), ("GameStreamSink", "straight into moonlight-common-c", "a PC that runs Sunshine")]
    d.text(640, 104, "INPUT SINK", "lab")
    d.text(960, 104, "OTHER COMPUTER", "lab")
    for i, (sink, how, to) in enumerate(ways):
        y = 124 + i * 82
        cy = d.card(640, y, 262, sink, how, tick="tick2")
        d.curve(572, 262, 632, cy, "inp")
        d.line(f"M902 {cy} H952", "inp")
        d.box(960, y, 212, 58, "card", 12)
        d.text(978, cy + 5, to, "sub")
    d.panel(28, 464, 1144, 122, "Nothing stays pressed")
    d.cat("cat-emma.svg", 1080, 482, 76)
    d.text(48, 526, "A queue is full?", "h3")
    d.text(200, 526, "A key press is dropped, but letting go is sent again until it arrives.", "sub")
    d.text(48, 558, "You stop control?", "h3")
    d.text(200, 558, "Every key and button that may still be down is released on the other computer.", "sub")
    d.save()


def crates():
    d = Drawing("crates", "The 14 crates",
                "Five layers. cli_interface on top, then windowing, the five source clients, the shared parts, and "
                "pouncelot-types and pouncelot-config at the bottom. Each layer uses only the layers below it.", 640)
    layers = [("Program", "good", [("cli_interface", "starts and connects everything")]),
              ("Window", "good", [("windowing", "window, drawing, menus, settings, controls")]),
              ("Sources", "blue", [("gamestream_client", "Sunshine"), ("vnc_client", "VNC"), ("spice_client", "SPICE"), ("incus_client", "Incus"), ("rdp_client", "RDP")]),
              ("Shared parts", "card", [("core_pipeline", "cards, video, sound"), ("device_manager", "devices, files"), ("remote_input", "VNC, SPICE, RDP input"),
                                        ("input_forwarder", "CH9329 adapter"), ("moonlight_sys", "C library")]),
              ("Foundation", "card", [("pouncelot-config", "every setting"), ("pouncelot-types", "picture buffers")])]
    for i, (name, style, boxes) in enumerate(layers):
        y = 84 + i * 100
        d.box(28, y, 1144, 86, "panel", 18)
        d.text(48, y + 48, name.upper(), "lab")
        w = (964 - 12 * (len(boxes) - 1)) / len(boxes)
        for j, (crate, what) in enumerate(boxes):
            d.card(190 + j * (w + 12), y + 14, w, crate, what, style=style)
    d.text(48, 612, "Each layer uses only the layers below it, so a source can be worked on without touching the window.", "sub")
    d.save()


for draw in (overview, threads, picture, control, crates):
    draw()
