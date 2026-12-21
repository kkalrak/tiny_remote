"""RTSP display and reverse TCP input for an interactive Windows client."""
import argparse
import ctypes
import socket
import struct
import subprocess
import threading
import time
import tkinter as tk

from PIL import Image, ImageTk


class Viewer:
    def __init__(self, root, bind, port, stream):
        self.root = root
        self.stream = stream
        self.listener = socket.socket()
        self.listener.bind((bind, port))
        self.listener.listen(1)
        self.listener.setblocking(False)
        self.peer = None
        self.latest = None
        self.image = None
        self.geometry = None
        self.buttons = 0
        self.stop = threading.Event()
        self.decoder = None
        bar = tk.Frame(root)
        bar.pack(fill="x")
        for name, keys in [("시작 메뉴", (0xe05b,)), ("실행 (Win+R)", (0xe05b, 0x13)),
                           ("이전 창 (Alt+Tab)", (0x38, 0x0f))]:
            tk.Button(bar, text=name, command=lambda k=keys: self.chord(k)).pack(side="left")
        self.canvas = tk.Canvas(root, bg="black", highlightthickness=0)
        self.canvas.pack(fill="both", expand=True)
        self.item = self.canvas.create_image(0, 0, anchor="nw")
        self.canvas.bind("<Configure>", lambda e: self.draw())
        self.canvas.bind("<Motion>", self.mouse)
        for n, mask in [(1, 1), (2, 4), (3, 2)]:
            self.canvas.bind(f"<ButtonPress-{n}>", lambda e, m=mask: self.mouse(e, press=m))
            self.canvas.bind(f"<ButtonRelease-{n}>", lambda e, m=mask: self.mouse(e, release=m))
        self.canvas.bind("<MouseWheel>", lambda e: self.mouse(e, wheel=e.delta))
        self.canvas.bind("<KeyPress>", lambda e: self.key(e, True))
        self.canvas.bind("<KeyRelease>", lambda e: self.key(e, False))
        self.canvas.bind("<FocusOut>", lambda e: self.release())
        root.protocol("WM_DELETE_WINDOW", self.close)
        threading.Thread(target=self.read_video, daemon=True).start()
        self.tick()

    def read_video(self):
        while not self.stop.is_set():
            with subprocess.Popen(["ffmpeg", "-nostdin", "-loglevel", "error", "-timeout",
                    "3000000", "-rtsp_transport", "tcp", "-threads", "1", "-i", self.stream,
                    "-an", "-f", "image2pipe", "-c:v", "ppm", "pipe:1"],
                    stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                    creationflags=subprocess.CREATE_NO_WINDOW) as proc:
                self.decoder = proc
                if self.stop.is_set():
                    proc.terminate()
                    return
                pipe = proc.stdout
                while pipe.readline() == b"P6\n":
                    w, h = map(int, pipe.readline().split())
                    if pipe.readline().strip() != b"255":
                        break
                    pixels = pipe.read(w*h*3)
                    if len(pixels) != w*h*3:
                        break
                    self.latest = time.monotonic(), Image.frombytes("RGB", (w,h), pixels)
                proc.terminate()
            self.stop.wait(1)

    def tick(self):
        if self.peer is None:
            try:
                self.peer, _ = self.listener.accept()
                self.peer.settimeout(.1)
                self.peer.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                self.last_ping = 0
            except BlockingIOError:
                pass
        if self.peer and time.monotonic()-self.last_ping >= 1:
            self.send(0)
            self.last_ping = time.monotonic()
        frame = self.latest
        if frame and time.monotonic()-frame[0] < 1.5:
            if self.image is not frame[1]:
                self.image = frame[1]
                self.draw()
        elif self.image:
            self.release()
            self.geometry = self.image = None
            self.canvas.itemconfigure(self.item, image="")
        self.root.title("Tiny Remote | 영상 {} | 입력 {}".format(
            "연결" if self.geometry else "대기", "연결" if self.peer else "대기"))
        self.root.after(15, self.tick)

    def draw(self):
        if self.image is None:
            return
        iw, ih = self.image.size
        cw, ch = self.canvas.winfo_width(), self.canvas.winfo_height()
        scale = min(cw/iw, ch/ih)
        w, h = max(1, round(iw*scale)), max(1, round(ih*scale))
        x, y = (cw-w)//2, (ch-h)//2
        self.photo = ImageTk.PhotoImage(self.image.resize((w,h), Image.Resampling.BILINEAR))
        self.canvas.coords(self.item, x, y)
        self.canvas.itemconfigure(self.item, image=self.photo)
        self.geometry = x, y, w, h

    def send(self, kind, flags=0, x=0, y=0, wheel=0):
        if self.peer:
            try:
                self.peer.sendall(struct.pack("<BBHHh", kind, flags, x, y, wheel))
            except OSError:
                self.peer.close()
                self.peer = None
                self.buttons = 0

    def mouse(self, e, press=0, release=0, wheel=0):
        if not self.geometry or not self.peer:
            return
        x,y,w,h = self.geometry
        if not (x <= e.x < x+w and y <= e.y < y+h) and (press or not self.buttons):
            return
        if press:
            self.canvas.focus_set()
        self.buttons = (self.buttons | press) & ~release
        nx = round(65535*min(max(e.x-x,0),w-1)/max(w-1,1))
        ny = round(65535*min(max(e.y-y,0),h-1)/max(h-1,1))
        self.send(1, self.buttons, nx, ny, wheel)

    def key(self, e, down):
        scan = ctypes.windll.user32.MapVirtualKeyW(e.keycode, 4)
        if self.geometry and scan and scan >> 8 in (0, 0xe0):
            self.send(2, int(down), scan)
        return "break"

    def chord(self, keys):
        if self.geometry:
            self.release()
            for key in keys:
                self.send(2, 1, key)
            for key in reversed(keys):
                self.send(2, 0, key)
            self.canvas.focus_set()

    def release(self):
        self.send(3)
        self.buttons = 0

    def close(self):
        self.release()
        self.stop.set()
        if self.peer:
            self.peer.close()
        self.listener.close()
        if self.decoder:
            self.decoder.terminate()
        self.root.destroy()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--bind", default="127.0.0.1")
    parser.add_argument("--port", default=7010, type=int)
    parser.add_argument("--stream", default="rtsp://127.0.0.1:8554/screen")
    args = parser.parse_args()
    root = tk.Tk()
    root.geometry("900x675")
    viewer = Viewer(root, args.bind, args.port, args.stream)
    root.mainloop()
