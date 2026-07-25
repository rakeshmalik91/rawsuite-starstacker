"""
Star Trail Generator GUI
------------------------
A modern, dark-themed Desktop GUI for stacking long-exposure image sequences (ARW, JPG, PNG, TIFF)
into star trail images with ground & star stabilization, live previewing, and video export.
"""

import os
import sys
import threading
import queue
import time
from PIL import Image, ImageTk, ImageOps

import tkinter as tk
from tkinter import ttk, filedialog, messagebox, scrolledtext

# Try importing TkinterDnD for drag and drop support
try:
    from tkinterdnd2 import DND_FILES, TkinterDnD
    HAS_TKDND = True
except ImportError:
    HAS_TKDND = False
    DND_FILES = None

# Try importing Matplotlib for analytics graphs
try:
    import matplotlib
    matplotlib.use("TkAgg")
    from matplotlib.figure import Figure
    from matplotlib.backends.backend_tkagg import FigureCanvasTkAgg
    HAS_MATPLOTLIB = True
except ImportError:
    HAS_MATPLOTLIB = False

from star_trail_core import stack_star_trails, get_default_output
from star_trail_core.constants import (
    DEFAULT_BRIGHTNESS_LIMIT,
    DEFAULT_MAX_ROTATION,
    DEFAULT_MOTION_WIDTH,
)

# Dark Theme Color Palette
BG_DARK = "#12141C"
CARD_BG = "#1A1D28"
CARD_BORDER = "#2A2E3D"
INPUT_BG = "#222634"
TEXT_PRIMARY = "#F3F4F6"
TEXT_MUTED = "#9CA3AF"
ACCENT_BLUE = "#3B82F6"
ACCENT_CYAN = "#06B6D4"
ACCENT_GREEN = "#10B981"
ACCENT_RED = "#EF4444"


class StarTrailGUI:
    def __init__(self, root):
        self.root = root
        self.root.title("Star Trail Generator")
        self.root.geometry("1200x820")
        self.root.minsize(1000, 700)
        self.root.configure(bg=BG_DARK)

        # Maximize window by default
        try:
            self.root.state("zoomed")
        except Exception:
            try:
                self.root.attributes("-zoomed", True)
            except Exception:
                pass

        # Thread & Cancellation State
        self.is_processing = False
        self.cancel_requested = False
        self.msg_queue = queue.Queue()

        # Image state for preview
        self.current_preview_image = None
        self.tk_preview = None

        self._configure_styles()
        self._build_ui()
        self._setup_drag_and_drop()

        # Keyboard Navigation (Left / Right arrow keys)
        self.root.bind("<Left>", lambda e: self._navigate_filmstrip(-1))
        self.root.bind("<Right>", lambda e: self._navigate_filmstrip(1))

        # Start periodic queue checking
        self.root.after(100, self._process_queue)

    def _configure_styles(self):
        style = ttk.Style()
        style.theme_use("clam")

        # Configure colors
        style.configure(".", background=BG_DARK, foreground=TEXT_PRIMARY, font=("Segoe UI", 9))
        style.configure("TFrame", background=BG_DARK)
        style.configure("Card.TFrame", background=CARD_BG, relief="flat")
        style.configure("TLabel", background=BG_DARK, foreground=TEXT_PRIMARY)
        style.configure("Card.TLabel", background=CARD_BG, foreground=TEXT_PRIMARY)
        style.configure("Muted.TLabel", background=CARD_BG, foreground=TEXT_MUTED, font=("Segoe UI", 8))
        style.configure("Header.TLabel", background=CARD_BG, foreground=ACCENT_CYAN, font=("Segoe UI", 12, "bold"))
        style.configure("Title.TLabel", background=BG_DARK, foreground=TEXT_PRIMARY, font=("Segoe UI", 16, "bold"))
        
        style.configure("TCheckbutton", background=CARD_BG, foreground=TEXT_PRIMARY, font=("Segoe UI", 9))
        style.map("TCheckbutton", background=[("active", CARD_BG)])

        style.configure("TCombobox", fieldbackground=INPUT_BG, background=CARD_BG, foreground=TEXT_PRIMARY)
        style.configure("TSpinbox", fieldbackground=INPUT_BG, background=CARD_BG, foreground=TEXT_PRIMARY)
        style.configure("TEntry", fieldbackground=INPUT_BG, foreground=TEXT_PRIMARY)

        # Progress bar
        style.configure("Horizontal.TProgressbar", troughcolor=INPUT_BG, background=ACCENT_BLUE, bordercolor=CARD_BG, thickness=12)

        # Notebook & Tabs
        style.configure("TNotebook", background=CARD_BG, borderwidth=0)
        style.configure("TNotebook.Tab", background=INPUT_BG, foreground=TEXT_MUTED, font=("Segoe UI", 8, "bold"), padding=[10, 4])
        style.map("TNotebook.Tab", background=[("selected", CARD_BG)], foreground=[("selected", ACCENT_CYAN)])

    def _build_ui(self):
        # Top Header Bar
        header_frame = tk.Frame(self.root, bg=BG_DARK, height=50)
        header_frame.pack(fill="x", padx=20, pady=10)

        title_lbl = tk.Label(header_frame, text="✨ Star Trail Generator", font=("Segoe UI", 16, "bold"), fg=TEXT_PRIMARY, bg=BG_DARK)
        title_lbl.pack(side="left")

        subtitle_lbl = tk.Label(header_frame, text="Stack long exposures with wind & celestial stabilization", font=("Segoe UI", 9), fg=TEXT_MUTED, bg=BG_DARK)
        subtitle_lbl.pack(side="left", padx=15, pady=4)

        # Main Paned / Split Layout
        main_container = tk.Frame(self.root, bg=BG_DARK)
        main_container.pack(fill="both", expand=True, padx=20, pady=(0, 20))

        # Left Column (Controls & Settings - Fixed Sidebar)
        left_col = tk.Frame(main_container, bg=BG_DARK, width=460)
        left_col.pack(side="left", fill="y", padx=(0, 10))
        left_col.pack_propagate(False)

        # Right Column (Preview & Progress Log)
        right_col = tk.Frame(main_container, bg=BG_DARK)
        right_col.pack(side="right", fill="both", expand=True)

        self._build_sidebar(left_col)
        self._build_preview_and_log(right_col)

    def _build_sidebar(self, parent):
        # Canvas + Scrollbar for sidebar controls
        canvas = tk.Canvas(parent, bg=BG_DARK, highlightthickness=0)
        scrollbar = ttk.Scrollbar(parent, orient="vertical", command=canvas.yview)
        scrollable_frame = tk.Frame(canvas, bg=BG_DARK)

        scrollable_frame.bind(
            "<Configure>",
            lambda e: canvas.configure(scrollregion=canvas.bbox("all"))
        )

        canvas_window = canvas.create_window((0, 0), window=scrollable_frame, anchor="nw")
        canvas.configure(yscrollcommand=scrollbar.set)

        def _on_canvas_configure(event):
            canvas.itemconfig(canvas_window, width=max(1, event.width - 12))

        canvas.bind("<Configure>", _on_canvas_configure)

        def _on_mousewheel(event):
            canvas.yview_scroll(int(-1 * (event.delta / 120)), "units")
        canvas.bind_all("<MouseWheel>", _on_mousewheel)

        canvas.pack(side="left", fill="both", expand=True)
        scrollbar.pack(side="right", fill="y")

        # --- SECTION 1: Source & Dropzone Card ---
        drop_card = tk.Frame(scrollable_frame, bg=CARD_BG, highlightbackground=CARD_BORDER, highlightthickness=1, bd=0)
        drop_card.pack(fill="x", pady=5)

        tk.Label(drop_card, text="📁 Input Image Sequence", font=("Segoe UI", 10, "bold"), fg=ACCENT_CYAN, bg=CARD_BG).pack(anchor="w", padx=12, pady=(10, 4))
        
        self.drop_target_lbl = tk.Label(
            drop_card,
            text="Drag & Drop Folder Here\nor click 'Browse...'",
            font=("Segoe UI", 9, "italic"),
            fg=TEXT_MUTED,
            bg=INPUT_BG,
            relief="groove",
            bd=1,
            height=3
        )
        self.drop_target_lbl.pack(fill="x", padx=12, pady=4)

        src_path_frame = tk.Frame(drop_card, bg=CARD_BG)
        src_path_frame.pack(fill="x", padx=12, pady=4)

        self.src_dir_var = tk.StringVar()
        src_entry = tk.Entry(src_path_frame, textvariable=self.src_dir_var, bg=INPUT_BG, fg=TEXT_PRIMARY, insertbackground=TEXT_PRIMARY, relief="flat", bd=4)
        src_entry.pack(side="left", fill="x", expand=True, padx=(0, 6))

        browse_btn = tk.Button(src_path_frame, text="Browse...", command=self._browse_src_dir, bg=ACCENT_BLUE, fg="white", activebackground="#2563EB", activeforeground="white", relief="flat", font=("Segoe UI", 8, "bold"), padx=10)
        browse_btn.pack(side="right")

        self.files_info_lbl = tk.Label(drop_card, text="No sequence loaded", font=("Segoe UI", 8), fg=TEXT_MUTED, bg=CARD_BG)
        self.files_info_lbl.pack(anchor="w", padx=12, pady=(2, 4))

        limit_frame = tk.Frame(drop_card, bg=CARD_BG)
        limit_frame.pack(fill="x", padx=12, pady=(0, 10))

        tk.Label(limit_frame, text="Frame Limit:", font=("Segoe UI", 8), fg=TEXT_PRIMARY, bg=CARD_BG).pack(side="left")
        self.limit_var = tk.StringVar(value="0")
        limit_entry = tk.Entry(limit_frame, textvariable=self.limit_var, width=8, bg=INPUT_BG, fg=TEXT_PRIMARY, insertbackground=TEXT_PRIMARY, relief="flat", bd=3)
        limit_entry.pack(side="left", padx=6)
        tk.Label(limit_frame, text="(0 = process all frames)", font=("Segoe UI", 8, "italic"), fg=TEXT_MUTED, bg=CARD_BG).pack(side="left")

        self.src_dir_var.trace_add("write", lambda *args: self._on_src_dir_changed())

        # --- SECTION 2: Output Settings Card ---
        out_card = tk.Frame(scrollable_frame, bg=CARD_BG, highlightbackground=CARD_BORDER, highlightthickness=1, bd=0)
        out_card.pack(fill="x", pady=5)

        tk.Label(out_card, text="💾 Output Path & Mode", font=("Segoe UI", 10, "bold"), fg=ACCENT_CYAN, bg=CARD_BG).pack(anchor="w", padx=12, pady=(10, 4))

        out_path_frame = tk.Frame(out_card, bg=CARD_BG)
        out_path_frame.pack(fill="x", padx=12, pady=4)

        self.output_path_var = tk.StringVar()
        out_entry = tk.Entry(out_path_frame, textvariable=self.output_path_var, bg=INPUT_BG, fg=TEXT_PRIMARY, insertbackground=TEXT_PRIMARY, relief="flat", bd=4)
        out_entry.pack(side="left", fill="x", expand=True, padx=(0, 6))

        out_browse_btn = tk.Button(out_path_frame, text="Save As...", command=self._browse_output_path, bg=CARD_BORDER, fg=TEXT_PRIMARY, activebackground="#3A3F52", relief="flat", font=("Segoe UI", 8), padx=8)
        out_browse_btn.pack(side="right")

        opts_frame = tk.Frame(out_card, bg=CARD_BG)
        opts_frame.pack(fill="x", padx=12, pady=(4, 10))

        self.overwrite_var = tk.BooleanVar(value=False)
        self.skip_var = tk.BooleanVar(value=False)
        self.save_steps_var = tk.BooleanVar(value=False)
        self.save_jpg_var = tk.BooleanVar(value=False)

        chk_ow = tk.Checkbutton(opts_frame, text="Overwrite existing", variable=self.overwrite_var, bg=CARD_BG, fg=TEXT_PRIMARY, selectcolor=INPUT_BG, activebackground=CARD_BG, activeforeground=TEXT_PRIMARY)
        chk_ow.pack(side="left")

        chk_steps = tk.Checkbutton(opts_frame, text="Save steps", variable=self.save_steps_var, bg=CARD_BG, fg=TEXT_PRIMARY, selectcolor=INPUT_BG, activebackground=CARD_BG, activeforeground=TEXT_PRIMARY)
        chk_steps.pack(side="left", padx=10)

        # --- SECTION 3: Stabilization & Alignment Card ---
        stab_card = tk.Frame(scrollable_frame, bg=CARD_BG, highlightbackground=CARD_BORDER, highlightthickness=1, bd=0)
        stab_card.pack(fill="x", pady=5)

        tk.Label(stab_card, text="🎯 Stabilization Options", font=("Segoe UI", 10, "bold"), fg=ACCENT_CYAN, bg=CARD_BG).pack(anchor="w", padx=12, pady=(10, 4))

        self.ground_stab_var = tk.BooleanVar(value=True)
        chk_ground = tk.Checkbutton(
            stab_card,
            text="Ground Stabilization (Remove wind jitter)",
            variable=self.ground_stab_var,
            bg=CARD_BG, fg=TEXT_PRIMARY, selectcolor=INPUT_BG, activebackground=CARD_BG, activeforeground=TEXT_PRIMARY,
            command=self._on_stab_toggled
        )
        chk_ground.pack(anchor="w", padx=12, pady=2)

        self.ground_shear_var = tk.BooleanVar(value=False)
        chk_shear = tk.Checkbutton(
            stab_card,
            text="Enable Minor Shear Correction [Experimental]",
            variable=self.ground_shear_var,
            bg=CARD_BG, fg=TEXT_PRIMARY, selectcolor=INPUT_BG, activebackground=CARD_BG, activeforeground=TEXT_PRIMARY
        )
        chk_shear.pack(anchor="w", padx=24, pady=2)

        self.star_stab_var = tk.BooleanVar(value=False)
        chk_star = tk.Checkbutton(
            stab_card,
            text="Star Stabilization (Lock celestial pivot) [Experimental]",
            variable=self.star_stab_var,
            bg=CARD_BG, fg=TEXT_PRIMARY, selectcolor=INPUT_BG, activebackground=CARD_BG, activeforeground=TEXT_PRIMARY,
            command=self._on_stab_toggled
        )
        chk_star.pack(anchor="w", padx=12, pady=2)

        # Advanced stab params
        stab_params_frame = tk.Frame(stab_card, bg=CARD_BG)
        stab_params_frame.pack(fill="x", padx=12, pady=(6, 10))

        # Max Rotation
        tk.Label(stab_params_frame, text="Max Rotation (°):", bg=CARD_BG, fg=TEXT_PRIMARY).grid(row=0, column=0, sticky="w", pady=2)
        self.max_rot_var = tk.StringVar(value=str(DEFAULT_MAX_ROTATION))
        rot_entry = tk.Entry(stab_params_frame, textvariable=self.max_rot_var, width=8, bg=INPUT_BG, fg=TEXT_PRIMARY, insertbackground=TEXT_PRIMARY, relief="flat", bd=3)
        rot_entry.grid(row=0, column=1, sticky="w", padx=6, pady=2)

        # Motion Analysis Width
        tk.Label(stab_params_frame, text="Motion Width (px):", bg=CARD_BG, fg=TEXT_PRIMARY).grid(row=0, column=2, sticky="w", padx=(12, 0), pady=2)
        self.motion_width_var = tk.StringVar(value=str(DEFAULT_MOTION_WIDTH))
        width_entry = tk.Entry(stab_params_frame, textvariable=self.motion_width_var, width=8, bg=INPUT_BG, fg=TEXT_PRIMARY, insertbackground=TEXT_PRIMARY, relief="flat", bd=3)
        width_entry.grid(row=0, column=3, sticky="w", padx=6, pady=2)

        # Smooth Radius
        tk.Label(stab_params_frame, text="Smooth Radius:", bg=CARD_BG, fg=TEXT_PRIMARY).grid(row=1, column=0, sticky="w", pady=2)
        self.smooth_radius_var = tk.StringVar(value="Auto")
        smooth_entry = tk.Entry(stab_params_frame, textvariable=self.smooth_radius_var, width=8, bg=INPUT_BG, fg=TEXT_PRIMARY, insertbackground=TEXT_PRIMARY, relief="flat", bd=3)
        smooth_entry.grid(row=1, column=1, sticky="w", padx=6, pady=2)

        # --- SECTION 4: Image & Filtering Card ---
        img_card = tk.Frame(scrollable_frame, bg=CARD_BG, highlightbackground=CARD_BORDER, highlightthickness=1, bd=0)
        img_card.pack(fill="x", pady=5)

        tk.Label(img_card, text="☀️ Brightness & Filtering", font=("Segoe UI", 10, "bold"), fg=ACCENT_CYAN, bg=CARD_BG).pack(anchor="w", padx=12, pady=(10, 4))

        bright_slider_frame = tk.Frame(img_card, bg=CARD_BG)
        bright_slider_frame.pack(fill="x", padx=12, pady=2)

        tk.Label(bright_slider_frame, text="Brightness Boost:", bg=CARD_BG, fg=TEXT_PRIMARY).pack(side="left")
        self.bright_val_lbl = tk.Label(bright_slider_frame, text="1.0x", font=("Segoe UI", 9, "bold"), bg=CARD_BG, fg=ACCENT_BLUE)
        self.bright_val_lbl.pack(side="right")

        self.bright_var = tk.DoubleVar(value=1.0)
        bright_slider = tk.Scale(
            img_card, from_=0.5, to=3.0, resolution=0.1, orient="horizontal",
            variable=self.bright_var, bg=CARD_BG, fg=TEXT_PRIMARY, highlightthickness=0,
            troughcolor=INPUT_BG, activebackground=ACCENT_BLUE,
            command=lambda v: self.bright_val_lbl.config(text=f"{float(v):.1f}x")
        )
        bright_slider.pack(fill="x", padx=12, pady=(0, 6))

        filter_frame = tk.Frame(img_card, bg=CARD_BG)
        filter_frame.pack(fill="x", padx=12, pady=(4, 10))

        tk.Label(filter_frame, text="Brightness Filter:", bg=CARD_BG, fg=TEXT_PRIMARY).pack(side="left")
        self.bright_limit_var = tk.StringVar(value="auto")
        bright_limit_cb = ttk.Combobox(filter_frame, textvariable=self.bright_limit_var, values=["auto", "none / 1.0", "0.95", "0.90", "0.85"], width=12)
        bright_limit_cb.pack(side="left", padx=8)

        chk_jpg = tk.Checkbutton(img_card, text="Save converted JPEGs (for ARW)", variable=self.save_jpg_var, bg=CARD_BG, fg=TEXT_PRIMARY, selectcolor=INPUT_BG, activebackground=CARD_BG, activeforeground=TEXT_PRIMARY)
        chk_jpg.pack(anchor="w", padx=12, pady=(0, 10))

        # --- SECTION 5: Video Export Card ---
        vid_card = tk.Frame(scrollable_frame, bg=CARD_BG, highlightbackground=CARD_BORDER, highlightthickness=1, bd=0)
        vid_card.pack(fill="x", pady=5)

        tk.Label(vid_card, text="🎬 Video Export Options", font=("Segoe UI", 10, "bold"), fg=ACCENT_CYAN, bg=CARD_BG).pack(anchor="w", padx=12, pady=(10, 4))

        self.enable_video_var = tk.BooleanVar(value=False)
        chk_video = tk.Checkbutton(
            vid_card,
            text="Enable Video Export",
            variable=self.enable_video_var,
            bg=CARD_BG, fg=TEXT_PRIMARY, selectcolor=INPUT_BG, activebackground=CARD_BG, activeforeground=TEXT_PRIMARY,
            command=self._on_video_toggled
        )
        chk_video.pack(anchor="w", padx=12, pady=(0, 6))

        self.vid_body_frame = tk.Frame(vid_card, bg=CARD_BG)

        vid_mode_frame = tk.Frame(self.vid_body_frame, bg=CARD_BG)
        vid_mode_frame.pack(fill="x", pady=2)

        tk.Label(vid_mode_frame, text="Video Mode:", bg=CARD_BG, fg=TEXT_PRIMARY).pack(side="left")
        self.video_mode_var = tk.StringVar(value="trail (Growing Stack)")
        vid_mode_cb = ttk.Combobox(vid_mode_frame, textvariable=self.video_mode_var, values=["trail (Growing Stack)", "no-trail (Stabilized Sequence)"], width=24)
        vid_mode_cb.pack(side="left", padx=8)

        vid_params_frame = tk.Frame(self.vid_body_frame, bg=CARD_BG)
        vid_params_frame.pack(fill="x", pady=(6, 10))

        tk.Label(vid_params_frame, text="FPS:", bg=CARD_BG, fg=TEXT_PRIMARY).grid(row=0, column=0, sticky="w", pady=2)
        self.fps_var = tk.StringVar(value="30")
        fps_entry = tk.Entry(vid_params_frame, textvariable=self.fps_var, width=6, bg=INPUT_BG, fg=TEXT_PRIMARY, insertbackground=TEXT_PRIMARY, relief="flat", bd=3)
        fps_entry.grid(row=0, column=1, sticky="w", padx=6, pady=2)

        tk.Label(vid_params_frame, text="Resolution:", bg=CARD_BG, fg=TEXT_PRIMARY).grid(row=0, column=2, sticky="w", padx=(12, 0), pady=2)
        self.video_res_var = tk.StringVar(value="4K (3840)")
        res_cb = ttk.Combobox(vid_params_frame, textvariable=self.video_res_var, values=["4K (3840)", "1080p (1920)", "Original (0)"], width=14)
        res_cb.grid(row=0, column=3, sticky="w", padx=6, pady=2)

        # Initially hidden if enable_video_var is False
        if self.enable_video_var.get():
            self.vid_body_frame.pack(fill="x", padx=12, pady=(0, 10))

        # --- SECTION 6: Execution Controls ---
        exec_card = tk.Frame(scrollable_frame, bg=CARD_BG, highlightbackground=CARD_BORDER, highlightthickness=1, bd=0)
        exec_card.pack(fill="x", pady=(5, 15))

        tk.Label(exec_card, text="⚙️ CPU & Processing", font=("Segoe UI", 10, "bold"), fg=ACCENT_CYAN, bg=CARD_BG).pack(anchor="w", padx=12, pady=(10, 4))

        threads_frame = tk.Frame(exec_card, bg=CARD_BG)
        threads_frame.pack(fill="x", padx=12, pady=2)

        tk.Label(threads_frame, text="RAW Processing Threads:", bg=CARD_BG, fg=TEXT_PRIMARY).pack(side="left")
        self.threads_var = tk.StringVar(value=str(os.cpu_count() or 4))
        threads_entry = tk.Entry(threads_frame, textvariable=self.threads_var, width=6, bg=INPUT_BG, fg=TEXT_PRIMARY, insertbackground=TEXT_PRIMARY, relief="flat", bd=3)
        threads_entry.pack(side="left", padx=8)

        btn_container = tk.Frame(exec_card, bg=CARD_BG)
        btn_container.pack(fill="x", padx=12, pady=12)

        self.start_btn = tk.Button(
            btn_container, text="🚀 START STACKING", command=self._start_stacking,
            bg=ACCENT_BLUE, fg="white", activebackground="#2563EB", activeforeground="white",
            font=("Segoe UI", 11, "bold"), relief="flat", pady=8
        )
        self.start_btn.pack(side="left", fill="x", expand=True, padx=(0, 6))

        self.cancel_btn = tk.Button(
            btn_container, text="🛑 Cancel", command=self._cancel_stacking,
            bg=CARD_BORDER, fg=TEXT_MUTED, activebackground=ACCENT_RED, activeforeground="white",
            font=("Segoe UI", 10, "bold"), relief="flat", pady=8, state="disabled"
        )
        self.cancel_btn.pack(side="right")

    def _build_preview_and_log(self, parent):
        # Top section: Notebook with Live Stack & Final Output tabs
        self.preview_notebook = ttk.Notebook(parent)
        self.preview_notebook.pack(fill="both", expand=True, pady=(5, 5))

        # --- TAB 1: Live Stack & Filmstrip ---
        self.tab_live = tk.Frame(self.preview_notebook, bg=CARD_BG)
        self.preview_notebook.add(self.tab_live, text="🖼️ Sequence & Live Stack")

        prev_header = tk.Frame(self.tab_live, bg=CARD_BG)
        prev_header.pack(fill="x", padx=12, pady=6)

        tk.Label(prev_header, text="🖼️ Live Stacking Preview", font=("Segoe UI", 11, "bold"), fg=ACCENT_CYAN, bg=CARD_BG).pack(side="left")
        self.preview_status_lbl = tk.Label(prev_header, text="Idle", font=("Segoe UI", 9), fg=TEXT_MUTED, bg=CARD_BG)
        self.preview_status_lbl.pack(side="right")

        self.preview_canvas = tk.Canvas(self.tab_live, bg="#0D0E14", highlightthickness=0)
        self.preview_canvas.pack(fill="both", expand=True, padx=12, pady=(0, 4))
        self.preview_canvas.bind("<Configure>", self._on_preview_resize)

        self.preview_placeholder = self.preview_canvas.create_text(
            400, 200, text="Drag & drop a folder or images here to load sequence",
            font=("Segoe UI", 11, "italic"), fill=TEXT_MUTED, anchor="center"
        )

        # Filmstrip Scroller Card
        filmstrip_card = tk.Frame(self.tab_live, bg="#13151F", height=105)
        filmstrip_card.pack(fill="x", padx=12, pady=(0, 8))

        filmstrip_header = tk.Frame(filmstrip_card, bg="#13151F")
        filmstrip_header.pack(fill="x", padx=8, pady=(4, 2))
        tk.Label(filmstrip_header, text="🎞️ Image Sequence Filmstrip (click frame to view)", font=("Segoe UI", 8, "bold"), fg=TEXT_MUTED, bg="#13151F").pack(side="left")
        self.filmstrip_summary_lbl = tk.Label(filmstrip_header, text="0 frames", font=("Segoe UI", 8), fg=ACCENT_CYAN, bg="#13151F")
        self.filmstrip_summary_lbl.pack(side="right")

        self.filmstrip_canvas = tk.Canvas(filmstrip_card, bg="#0D0E14", height=90, highlightthickness=0)
        self.filmstrip_scrollbar = ttk.Scrollbar(filmstrip_card, orient="horizontal", command=self.filmstrip_canvas.xview)
        self.filmstrip_inner = tk.Frame(self.filmstrip_canvas, bg="#0D0E14")

        self.filmstrip_window = self.filmstrip_canvas.create_window((0, 0), window=self.filmstrip_inner, anchor="nw")
        self.filmstrip_inner.bind("<Configure>", lambda e: self.filmstrip_canvas.configure(scrollregion=self.filmstrip_canvas.bbox("all")))
        self.filmstrip_canvas.configure(xscrollcommand=self.filmstrip_scrollbar.set)

        self.filmstrip_canvas.pack(fill="both", expand=True, side="top", padx=4, pady=2)
        self.filmstrip_scrollbar.pack(fill="x", side="bottom", padx=4)

        # --- TAB 2: Phase 1 Brightness Graph ---
        self.tab_p1_graph = tk.Frame(self.preview_notebook, bg=CARD_BG)
        self.preview_notebook.add(self.tab_p1_graph, text="☀️ Phase 1: Brightness")

        p1_header = tk.Frame(self.tab_p1_graph, bg=CARD_BG)
        p1_header.pack(fill="x", padx=12, pady=6)

        tk.Label(p1_header, text="☀️ Phase 1: Frame Brightness Analysis & Overexposure Cutoff", font=("Segoe UI", 11, "bold"), fg=ACCENT_CYAN, bg=CARD_BG).pack(side="left")
        self.p1_graph_status_lbl = tk.Label(p1_header, text="Awaiting analysis...", font=("Segoe UI", 9), fg=TEXT_MUTED, bg=CARD_BG)
        self.p1_graph_status_lbl.pack(side="right")

        self.p1_graph_container = tk.Frame(self.tab_p1_graph, bg="#0D0E14")
        self.p1_graph_container.pack(fill="both", expand=True, padx=12, pady=(0, 8))

        if HAS_MATPLOTLIB:
            self.p1_fig = Figure(figsize=(8, 4.5), dpi=100, facecolor="#12141C")
            self.p1_fig.subplots_adjust(left=0.08, right=0.95, top=0.90, bottom=0.12)
            self.p1_ax = self.p1_fig.add_subplot(1, 1, 1)
            self.p1_ax.set_facecolor("#1A1D28")
            self.p1_canvas = FigureCanvasTkAgg(self.p1_fig, master=self.p1_graph_container)
            self.p1_canvas_widget = self.p1_canvas.get_tk_widget()
            self.p1_canvas_widget.pack(fill="both", expand=True)

        self.p1_graph_placeholder = tk.Label(
            self.p1_graph_container,
            text="☀️ Phase 1 Frame Brightness profile chart will appear here automatically during processing",
            font=("Segoe UI", 11, "italic"), fg=TEXT_MUTED, bg="#0D0E14"
        )
        self.p1_graph_placeholder.place(relx=0.5, rely=0.5, anchor="center")

        # --- TAB 3: Phase 2 Motion Jitter Graph ---
        self.tab_p2_graph = tk.Frame(self.preview_notebook, bg=CARD_BG)
        self.preview_notebook.add(self.tab_p2_graph, text="🎯 Phase 2: Motion Jitter")

        p2_header = tk.Frame(self.tab_p2_graph, bg=CARD_BG)
        p2_header.pack(fill="x", padx=12, pady=6)

        tk.Label(p2_header, text="🎯 Phase 2: Camera Motion & Wind Jitter Analysis", font=("Segoe UI", 11, "bold"), fg=ACCENT_CYAN, bg=CARD_BG).pack(side="left")
        self.p2_graph_status_lbl = tk.Label(p2_header, text="Awaiting analysis...", font=("Segoe UI", 9), fg=TEXT_MUTED, bg=CARD_BG)
        self.p2_graph_status_lbl.pack(side="right")

        self.p2_graph_container = tk.Frame(self.tab_p2_graph, bg="#0D0E14")
        self.p2_graph_container.pack(fill="both", expand=True, padx=12, pady=(0, 8))

        if HAS_MATPLOTLIB:
            self.p2_fig = Figure(figsize=(8, 4.5), dpi=100, facecolor="#12141C")
            self.p2_fig.subplots_adjust(hspace=0.42, left=0.08, right=0.90, top=0.90, bottom=0.12)
            self.p2_ax1 = self.p2_fig.add_subplot(2, 1, 1)
            self.p2_ax2 = self.p2_fig.add_subplot(2, 1, 2)
            self.p2_ax2_r = self.p2_ax2.twinx()
            self.p2_ax1.set_facecolor("#1A1D28")
            self.p2_ax2.set_facecolor("#1A1D28")
            self.p2_canvas = FigureCanvasTkAgg(self.p2_fig, master=self.p2_graph_container)
            self.p2_canvas_widget = self.p2_canvas.get_tk_widget()
            self.p2_canvas_widget.pack(fill="both", expand=True)

        self.p2_graph_placeholder = tk.Label(
            self.p2_graph_container,
            text="🎯 Phase 2 Camera Motion & Wind Jitter chart will appear here automatically during processing",
            font=("Segoe UI", 11, "italic"), fg=TEXT_MUTED, bg="#0D0E14"
        )
        self.p2_graph_placeholder.place(relx=0.5, rely=0.5, anchor="center")

        # State tracking for analytics
        self.p1_analytics_data = None
        self.p2_analytics_data = None

        # --- TAB 4: Final Output ---
        self.tab_output = tk.Frame(self.preview_notebook, bg=CARD_BG)
        self.preview_notebook.add(self.tab_output, text="🎉 Final Output")

        out_header = tk.Frame(self.tab_output, bg=CARD_BG)
        out_header.pack(fill="x", padx=12, pady=6)

        tk.Label(out_header, text="🎉 Stack Output & Export", font=("Segoe UI", 11, "bold"), fg=ACCENT_CYAN, bg=CARD_BG).pack(side="left")
        self.output_status_lbl = tk.Label(out_header, text="Awaiting completion...", font=("Segoe UI", 9), fg=TEXT_MUTED, bg=CARD_BG)
        self.output_status_lbl.pack(side="right")

        self.output_canvas = tk.Canvas(self.tab_output, bg="#0D0E14", highlightthickness=0)
        self.output_canvas.pack(fill="both", expand=True, padx=12, pady=(0, 6))
        self.output_canvas.bind("<Configure>", self._on_output_resize)

        self.output_placeholder = self.output_canvas.create_text(
            400, 200, text="Final stacked image and video export will be displayed here upon completion",
            font=("Segoe UI", 11, "italic"), fill=TEXT_MUTED, anchor="center"
        )

        out_action_frame = tk.Frame(self.tab_output, bg=CARD_BG)
        out_action_frame.pack(fill="x", padx=12, pady=(0, 8))

        self.output_details_lbl = tk.Label(out_action_frame, text="No output generated yet", font=("Segoe UI", 9), fg=TEXT_MUTED, bg=CARD_BG)
        self.output_details_lbl.pack(side="left")

        btn_box = tk.Frame(out_action_frame, bg=CARD_BG)
        btn_box.pack(side="right")

        btn_clear_out = tk.Button(btn_box, text="🧹 Clear Output & Logs", command=self._clear_logs_and_output, bg=CARD_BORDER, fg=TEXT_PRIMARY, activebackground="#3A3F52", font=("Segoe UI", 8, "bold"), padx=8, pady=3, relief="flat")
        btn_clear_out.pack(side="left", padx=4)

        btn_folder = tk.Button(btn_box, text="📁 Open Folder", command=self._open_output_folder, bg=CARD_BORDER, fg=TEXT_PRIMARY, activebackground="#3A3F52", font=("Segoe UI", 8, "bold"), padx=8, pady=3, relief="flat")
        btn_folder.pack(side="left", padx=4)

        btn_view_img = tk.Button(btn_box, text="🖼️ View Full Image", command=self._open_output_image, bg=CARD_BORDER, fg=TEXT_PRIMARY, activebackground="#3A3F52", font=("Segoe UI", 8, "bold"), padx=8, pady=3, relief="flat")
        btn_view_img.pack(side="left", padx=4)

        self.btn_open_video = tk.Button(btn_box, text="▶️ Open Video", command=self._open_output_video, bg=CARD_BORDER, fg=TEXT_MUTED, activebackground=ACCENT_BLUE, font=("Segoe UI", 8, "bold"), padx=8, pady=3, relief="flat", state="disabled")
        self.btn_open_video.pack(side="left", padx=4)

        # State tracking for filmstrip & output
        self.filmstrip_items = {}
        self.filmstrip_images = {}
        self.current_output_image = None
        self.tk_output_preview = None
        self.last_generated_output = None
        self.last_generated_video = None

        # Bottom half: Progress & Console Log
        log_card = tk.Frame(parent, bg=CARD_BG, highlightbackground=CARD_BORDER, highlightthickness=1, bd=0, height=220)
        log_card.pack(fill="x", pady=(5, 5))

        prog_header = tk.Frame(log_card, bg=CARD_BG)
        prog_header.pack(fill="x", padx=12, pady=(8, 4))

        self.phase_lbl = tk.Label(prog_header, text="Ready", font=("Segoe UI", 10, "bold"), fg=TEXT_PRIMARY, bg=CARD_BG)
        self.phase_lbl.pack(side="left")

        btn_clear_log = tk.Button(
            prog_header, text="🧹 Clear Logs & Reset", command=self._clear_logs_and_output,
            bg=CARD_BORDER, fg=TEXT_MUTED, activebackground="#3A3F52", activeforeground=TEXT_PRIMARY,
            font=("Segoe UI", 8, "bold"), padx=6, pady=2, relief="flat"
        )
        btn_clear_log.pack(side="right", padx=(6, 0))

        self.pct_lbl = tk.Label(prog_header, text="0%", font=("Segoe UI", 10, "bold"), fg=ACCENT_BLUE, bg=CARD_BG)
        self.pct_lbl.pack(side="right")

        self.progressbar = ttk.Progressbar(log_card, style="Horizontal.TProgressbar", mode="determinate")
        self.progressbar.pack(fill="x", padx=12, pady=2)

        self.eta_lbl = tk.Label(log_card, text="", font=("Segoe UI", 8), fg=TEXT_MUTED, bg=CARD_BG)
        self.eta_lbl.pack(anchor="w", padx=12, pady=(0, 4))

        # Notebook for phase-specific log tabs
        self.log_notebook = ttk.Notebook(log_card)
        self.log_notebook.pack(fill="both", expand=True, padx=12, pady=(0, 10))

        self.log_boxes = {}
        self.log_tab_indices = {}
        self.active_phase_key = None

        phases_info = [
            ("all", "📋 All Logs"),
            ("phase1", "☀️ Phase 1: Brightness"),
            ("phase2", "🎯 Phase 2: Motion"),
            ("phase3", "✨ Phase 3: Stacking"),
        ]

        for idx, (key, title) in enumerate(phases_info):
            frame = tk.Frame(self.log_notebook, bg=CARD_BG)
            box = scrolledtext.ScrolledText(
                frame, height=6, bg="#0A0B10", fg="#D1D5DB", insertbackground=TEXT_PRIMARY,
                font=("Consolas", 8), relief="flat", bd=2
            )
            box.pack(fill="both", expand=True)
            self.log_notebook.add(frame, text=title)
            self.log_boxes[key] = box
            self.log_tab_indices[key] = idx

        self.log_box = self.log_boxes["all"]

    def _setup_drag_and_drop(self):
        if HAS_TKDND and DND_FILES:
            targets = [self.drop_target_lbl, self.preview_canvas, self.tab_live, self.filmstrip_canvas]
            for target in targets:
                try:
                    target.drop_target_register(DND_FILES)
                    target.dnd_bind("<<Drop>>", self._on_drag_drop)
                except Exception:
                    pass
            self.drop_target_lbl.config(text="Drag & Drop Folder Here\nor click 'Browse...' (DnD Ready!)")

    def _on_drag_drop(self, event):
        data = event.data.strip()
        if not data:
            return

        import re
        paths = re.findall(r'\{([^}]+)\}|(\S+)', data)
        parsed_paths = [p[0] or p[1] for p in paths]

        if not parsed_paths:
            return

        first_path = parsed_paths[0]
        target_dir = first_path
        if os.path.isfile(first_path):
            target_dir = os.path.dirname(first_path)

        if os.path.isdir(target_dir):
            self.src_dir_var.set(target_dir)

    def _browse_src_dir(self):
        folder = filedialog.askdirectory(title="Select Input Image Directory")
        if folder:
            self.src_dir_var.set(folder)

    def _browse_output_path(self):
        filename = filedialog.asksaveasfilename(
            title="Save Star Trail Output As",
            defaultextension=".jpg",
            filetypes=[("JPEG Image", "*.jpg"), ("All Files", "*.*")]
        )
        if filename:
            self.output_path_var.set(filename)

    def _on_stab_toggled(self):
        self._update_default_output()

    def _on_video_toggled(self):
        if self.enable_video_var.get():
            self.vid_body_frame.pack(fill="x", padx=12, pady=(0, 10))
        else:
            self.vid_body_frame.pack_forget()

    def _on_src_dir_changed(self):
        src_dir = self.src_dir_var.get().strip()
        if not src_dir or not os.path.isdir(src_dir):
            self.files_info_lbl.config(text="No sequence loaded", fg=TEXT_MUTED)
            self._clear_filmstrip()
            return

        extensions = ('.arw', '.jpg', '.jpeg', '.png', '.tif', '.tiff')
        try:
            files = sorted([f for f in os.listdir(src_dir) if f.lower().endswith(extensions)])
            if files:
                ext_count = {}
                for f in files:
                    ext = os.path.splitext(f)[1].upper()
                    ext_count[ext] = ext_count.get(ext, 0) + 1
                ext_summary = ", ".join([f"{cnt} {ext}" for ext, cnt in ext_count.items()])
                self.files_info_lbl.config(text=f"Found {len(files)} images ({ext_summary})", fg=ACCENT_GREEN)

                # Check for frame limit
                try:
                    limit_val = int(self.limit_var.get().strip())
                except ValueError:
                    limit_val = 0
                if limit_val > 0:
                    files_to_show = files[:limit_val]
                else:
                    files_to_show = files

                self._build_filmstrip(src_dir, files_to_show)
                self._load_initial_preview(os.path.join(src_dir, files[0]))
            else:
                self.files_info_lbl.config(text="No compatible images (.arw, .jpg, .png, .tif) found", fg=ACCENT_RED)
                self._clear_filmstrip()
        except Exception as e:
            self.files_info_lbl.config(text=f"Error reading directory: {e}", fg=ACCENT_RED)
            self._clear_filmstrip()

        self._update_default_output()

    def _update_default_output(self):
        src_dir = self.src_dir_var.get().strip()
        if src_dir and os.path.isdir(src_dir):
            try:
                smooth_radius = None
                s_val = self.smooth_radius_var.get().strip()
                if s_val and s_val.lower() != "auto":
                    smooth_radius = int(s_val)

                default_out = get_default_output(
                    src_dir,
                    is_star_locked=self.star_stab_var.get(),
                    is_ground_locked=self.ground_stab_var.get(),
                    smooth_radius=smooth_radius
                )
                self.output_path_var.set(default_out)
            except Exception:
                pass

    def _clear_filmstrip(self):
        for widget in self.filmstrip_inner.winfo_children():
            widget.destroy()
        self.filmstrip_items.clear()
        self.filmstrip_images.clear()
        self.discarded_files = set()
        self.selected_filename = None
        self.filmstrip_summary_lbl.config(text="0 frames")

    def _build_filmstrip(self, src_dir, files):
        self._clear_filmstrip()
        self.filmstrip_summary_lbl.config(text=f"{len(files)} frames loaded")

        if files:
            self.selected_filename = files[0]

        for idx, fname in enumerate(files):
            f_path = os.path.join(src_dir, fname)

            card = tk.Frame(self.filmstrip_inner, bg="#1A1D28", highlightbackground="#2A2E3D", highlightthickness=1, bd=0)
            card.pack(side="left", padx=3, pady=2)

            ext = os.path.splitext(fname)[1].upper().replace(".", "")
            t_lbl = tk.Label(card, text=f"📷\n{ext}", font=("Segoe UI", 8, "bold"), fg=TEXT_MUTED, bg="#1A1D28", width=9, height=3)
            t_lbl.pack(padx=2, pady=(2, 0))

            fn_short = fname[:10] + ".." if len(fname) > 12 else fname
            n_lbl = tk.Label(card, text=f"#{idx+1} {fn_short}", font=("Segoe UI", 7), fg=TEXT_MUTED, bg="#1A1D28")
            n_lbl.pack(padx=2, pady=1)

            b_lbl = tk.Label(card, text="[OK]", font=("Segoe UI", 7, "bold"), fg=ACCENT_GREEN, bg="#1A1D28")
            b_lbl.pack(padx=2, pady=(0, 2))

            item_data = dict(
                card=card,
                thumb_lbl=t_lbl,
                name_lbl=n_lbl,
                badge_lbl=b_lbl,
                full_path=f_path,
                fname=fname
            )
            self.filmstrip_items[fname] = item_data

            def _click_handler(p=f_path, fn=fname):
                self._on_filmstrip_click(fn, p)

            for w in (card, t_lbl, n_lbl, b_lbl):
                w.bind("<Button-1>", lambda e, h=_click_handler: h())

        self._update_filmstrip_styles()

        # Load thumbnail for the first selected image automatically
        if files:
            self._load_single_thumbnail(files[0], os.path.join(src_dir, files[0]))

    def _update_filmstrip_styles(self):
        for fn, item in self.filmstrip_items.items():
            is_sel = (fn == self.selected_filename)
            is_disc = (fn in self.discarded_files)

            if is_sel:
                bg_color = "#1E2F40" if not is_disc else "#3D1A24"
                border_color = ACCENT_CYAN if not is_disc else ACCENT_RED
                item["card"].config(highlightbackground=border_color, highlightthickness=2, bg=bg_color)
                item["name_lbl"].config(bg=bg_color, fg=TEXT_PRIMARY)
                item["thumb_lbl"].config(bg=bg_color)
                item["badge_lbl"].config(bg=bg_color)
            elif is_disc:
                bg_color = "#2D171E"
                item["card"].config(highlightbackground=ACCENT_RED, highlightthickness=1, bg=bg_color)
                item["name_lbl"].config(bg=bg_color, fg=TEXT_MUTED)
                item["thumb_lbl"].config(bg=bg_color)
                item["badge_lbl"].config(text="[DISCARDED]", fg=ACCENT_RED, bg=bg_color)
            else:
                bg_color = "#1A1D28"
                item["card"].config(highlightbackground="#2A2E3D", highlightthickness=1, bg=bg_color)
                item["name_lbl"].config(bg=bg_color, fg=TEXT_MUTED)
                item["thumb_lbl"].config(bg=bg_color)
                item["badge_lbl"].config(text="[OK]", fg=ACCENT_GREEN, bg=bg_color)

    def _on_filmstrip_click(self, fname, f_path):
        # 1. Update selection highlight
        self.selected_filename = fname
        self._update_filmstrip_styles()

        # 2. Load preview into main canvas
        self._load_initial_preview(f_path, status_text=f"Previewing: {fname}")

        # 3. On-demand thumbnail loading for clicked frame
        self._load_single_thumbnail(fname, f_path)

    def _navigate_filmstrip(self, delta):
        if not self.filmstrip_items:
            return

        # Do not navigate if user is currently typing in an input field
        focus_widget = self.root.focus_get()
        if focus_widget and isinstance(focus_widget, (tk.Entry, ttk.Entry, ttk.Combobox)):
            return

        filenames = list(self.filmstrip_items.keys())
        if not filenames:
            return

        current_fn = self.selected_filename
        if current_fn in filenames:
            curr_idx = filenames.index(current_fn)
            new_idx = max(0, min(len(filenames) - 1, curr_idx + delta))
        else:
            new_idx = 0

        new_fname = filenames[new_idx]
        item = self.filmstrip_items[new_fname]
        self._on_filmstrip_click(new_fname, item["full_path"])
        self._scroll_filmstrip_to_item(new_fname)

    def _scroll_filmstrip_to_item(self, fname):
        if fname in self.filmstrip_items:
            try:
                card = self.filmstrip_items[fname]["card"]
                card_x = card.winfo_x()
                inner_w = max(1, self.filmstrip_inner.winfo_width())
                view_w = max(1, self.filmstrip_canvas.winfo_width())

                if inner_w > view_w:
                    fraction = max(0.0, min(1.0, (card_x - view_w / 2) / (inner_w - view_w)))
                    self.filmstrip_canvas.xview_moveto(fraction)
            except Exception:
                pass

    def _load_single_thumbnail(self, fname, f_path):
        if fname not in self.filmstrip_images:
            def _single_loader():
                try:
                    if fname.lower().endswith('.arw'):
                        import rawpy
                        with rawpy.imread(f_path) as raw:
                            rgb = raw.postprocess(use_camera_wb=True, half_size=True)
                            img = Image.fromarray(rgb)
                    else:
                        img = Image.open(f_path)
                        img = ImageOps.exif_transpose(img)

                    img.thumbnail((72, 48), Image.Resampling.BILINEAR)
                    self.msg_queue.put(("FILMSTRIP_THUMB", (fname, img)))
                except Exception:
                    pass
            threading.Thread(target=_single_loader, daemon=True).start()

    def _mark_discarded_files(self, ignored_files):
        self.discarded_files.update(ignored_files)
        self._update_filmstrip_styles()

    def _load_initial_preview(self, file_path, status_text="First frame preview"):
        def _loader():
            try:
                if file_path.lower().endswith('.arw'):
                    import rawpy
                    with rawpy.imread(file_path) as raw:
                        rgb = raw.postprocess(use_camera_wb=True, half_size=True)
                        img = Image.fromarray(rgb)
                else:
                    img = Image.open(file_path)
                    img = ImageOps.exif_transpose(img)

                self.root.after(0, lambda: self._update_preview_canvas(img, status_text=status_text))
            except Exception:
                pass
        threading.Thread(target=_loader, daemon=True).start()

    def _update_preview_canvas(self, pil_img, status_text=None):
        if pil_img is None:
            return

        self.current_preview_image = pil_img
        if status_text:
            self.preview_status_lbl.config(text=status_text)

        w_canvas = max(1, self.preview_canvas.winfo_width())
        h_canvas = max(1, self.preview_canvas.winfo_height())

        if w_canvas < 10 or h_canvas < 10:
            return

        img_w, img_h = pil_img.size
        scale = min(w_canvas / img_w, h_canvas / img_h)
        new_w, new_h = max(1, int(img_w * scale)), max(1, int(img_h * scale))

        resized = pil_img.resize((new_w, new_h), Image.Resampling.BILINEAR)
        self.tk_preview = ImageTk.PhotoImage(resized)

        self.preview_canvas.delete("all")
        self.preview_canvas.create_image(w_canvas // 2, h_canvas // 2, image=self.tk_preview, anchor="center")

    def _update_output_canvas(self, pil_img, status_text=None):
        if pil_img is None:
            return

        self.current_output_image = pil_img
        if status_text:
            self.output_status_lbl.config(text=status_text)

        w_canvas = max(1, self.output_canvas.winfo_width())
        h_canvas = max(1, self.output_canvas.winfo_height())

        if w_canvas < 10 or h_canvas < 10:
            return

        img_w, img_h = pil_img.size
        scale = min(w_canvas / img_w, h_canvas / img_h)
        new_w, new_h = max(1, int(img_w * scale)), max(1, int(img_h * scale))

        resized = pil_img.resize((new_w, new_h), Image.Resampling.BILINEAR)
        self.tk_output_preview = ImageTk.PhotoImage(resized)

        self.output_canvas.delete("all")
        self.output_canvas.create_image(w_canvas // 2, h_canvas // 2, image=self.tk_output_preview, anchor="center")

    def _on_preview_resize(self, event=None):
        w_canvas = max(1, self.preview_canvas.winfo_width())
        h_canvas = max(1, self.preview_canvas.winfo_height())
        if self.preview_placeholder and not self.current_preview_image:
            self.preview_canvas.coords(self.preview_placeholder, w_canvas / 2, h_canvas / 2)
        if self.current_preview_image:
            self._update_preview_canvas(self.current_preview_image)

    def _on_output_resize(self, event=None):
        w_canvas = max(1, self.output_canvas.winfo_width())
        h_canvas = max(1, self.output_canvas.winfo_height())
        if self.output_placeholder and not self.current_output_image:
            self.output_canvas.coords(self.output_placeholder, w_canvas / 2, h_canvas / 2)
        if self.current_output_image:
            self._update_output_canvas(self.current_output_image)

    def _log(self, text, phase_key=None):
        if "all" in self.log_boxes:
            self.log_boxes["all"].insert(tk.END, text + "\n")
            self.log_boxes["all"].see(tk.END)
        if phase_key and phase_key in self.log_boxes:
            self.log_boxes[phase_key].insert(tk.END, text + "\n")
            self.log_boxes[phase_key].see(tk.END)

    def _start_stacking(self):
        src_dir = self.src_dir_var.get().strip()
        if not src_dir or not os.path.isdir(src_dir):
            messagebox.showerror("Invalid Input", "Please select a valid input image directory.")
            return

        output_path = self.output_path_var.get().strip()
        if not output_path:
            messagebox.showerror("Invalid Output", "Please specify an output filename.")
            return

        try:
            limit_val = int(self.limit_var.get().strip())
        except ValueError:
            limit_val = 0

        try:
            bright_val = self.bright_var.get()
            threads = int(self.threads_var.get().strip())
            max_rot = float(self.max_rot_var.get().strip())
            motion_w = int(self.motion_width_var.get().strip())
        except ValueError as e:
            messagebox.showerror("Invalid Parameter", f"Please check numerical input fields:\n{e}")
            return

        smooth_radius = None
        s_val = self.smooth_radius_var.get().strip()
        if s_val and s_val.lower() != "auto":
            try:
                smooth_radius = int(s_val)
            except ValueError:
                messagebox.showerror("Invalid Parameter", "Smooth radius must be an integer or 'Auto'.")
                return

        b_limit_raw = self.bright_limit_var.get().strip()
        if b_limit_raw == "auto":
            brightness_limit = "auto"
        elif "none" in b_limit_raw.lower() or b_limit_raw == "1.0":
            brightness_limit = 1.0
        else:
            try:
                brightness_limit = float(b_limit_raw)
            except ValueError:
                brightness_limit = "auto"

        if self.enable_video_var.get():
            v_mode_raw = self.video_mode_var.get().lower()
            if "no-trail" in v_mode_raw:
                video_mode = "no-trail"
            else:
                video_mode = "trail"
        else:
            video_mode = None

        try:
            fps = int(self.fps_var.get().strip())
        except ValueError:
            fps = 30

        v_res_raw = self.video_res_var.get()
        if "1080p" in v_res_raw:
            video_width = 1920
        elif "original" in v_res_raw.lower():
            video_width = 0
        else:
            video_width = 3840

        self.is_processing = True
        self.cancel_requested = False
        self.active_phase_key = None
        self.start_btn.config(state="disabled", bg=CARD_BORDER)
        self.cancel_btn.config(state="normal", bg=ACCENT_RED, fg="white")

        for box in self.log_boxes.values():
            box.delete("1.0", tk.END)

        self._log("=== Starting Star Trail Stacking ===")
        self._log(f"Source: {src_dir}")
        self._log(f"Output: {output_path}")
        if limit_val > 0:
            self._log(f"Frame Limit: {limit_val}")

        kwargs = dict(
            src_dir=src_dir,
            output_path=output_path,
            limit=limit_val,
            overwrite=self.overwrite_var.get(),
            skip=self.skip_var.get(),
            save_jpg=self.save_jpg_var.get(),
            save_steps=self.save_steps_var.get(),
            bright=bright_val,
            threads=threads,
            star_stabilize=self.star_stab_var.get(),
            ground_stabilize=self.ground_stab_var.get(),
            ground_shear=self.ground_shear_var.get(),
            smooth_radius=smooth_radius,
            brightness_limit=brightness_limit,
            max_rotation=max_rot,
            motion_width=motion_w,
            video_mode=video_mode,
            fps=fps,
            video_width=video_width,
            progress_callback=self._on_worker_progress,
            step_callback=self._on_worker_step,
            cancel_check=lambda: self.cancel_requested
        )

        threading.Thread(target=self._worker_thread, kwargs=kwargs, daemon=True).start()

    def _cancel_stacking(self):
        if self.is_processing:
            self.cancel_requested = True
            self.cancel_btn.config(text="Cancelling...", state="disabled")
            self._log("\n[!] Cancellation requested. Stopping engine...")

    def _worker_thread(self, **kwargs):
        try:
            stack_star_trails(**kwargs)
            if self.cancel_requested:
                self.msg_queue.put(("CANCELLED", "Processing cancelled by user."))
            else:
                self.msg_queue.put(("DONE", "Stacking complete!"))
        except Exception as e:
            if self.cancel_requested:
                self.msg_queue.put(("CANCELLED", "Processing cancelled by user."))
            else:
                self.msg_queue.put(("ERROR", f"Error during execution: {e}"))

    def _on_worker_progress(self, phase, current, total, msg, **kwargs):
        self.msg_queue.put(("PROGRESS", (phase, current, total, msg)))
        if "ignored_files" in kwargs and kwargs["ignored_files"]:
            self.msg_queue.put(("DISCARDED_FILES", kwargs["ignored_files"]))
        if "analytics" in kwargs and kwargs["analytics"]:
            self.msg_queue.put(("ANALYTICS", kwargs["analytics"]))

    def _on_worker_step(self, stacked_image_np):
        now = time.time()
        # Throttle preview updates to max ~6 fps (every 150ms) to prevent UI thread freezing
        if hasattr(self, "_last_step_time") and (now - self._last_step_time < 0.15):
            return
        self._last_step_time = now

        try:
            h, w = stacked_image_np.shape[:2]
            max_dim = 960
            if max(h, w) > max_dim:
                step = int(max(h, w) / max_dim)
                preview_np = stacked_image_np[::step, ::step].copy()
            else:
                preview_np = stacked_image_np.copy()

            self.msg_queue.put(("STEP_IMAGE", preview_np))
        except Exception:
            pass

    def _process_queue(self):
        try:
            while True:
                msg_type, data = self.msg_queue.get_nowait()
                if msg_type == "PROGRESS":
                    phase, current, total, msg = data
                    self.phase_lbl.config(text=phase)
                    if total > 0:
                        pct = int((current / total) * 100)
                        self.progressbar["value"] = pct
                        self.pct_lbl.config(text=f"{pct}%")
                    else:
                        self.progressbar["value"] = 0
                        self.pct_lbl.config(text="0%")

                    self.eta_lbl.config(text=msg)

                    phase_lower = phase.lower()
                    phase_key = None
                    if "phase 1" in phase_lower or "brightness" in phase_lower:
                        phase_key = "phase1"
                    elif "phase 2" in phase_lower or "motion" in phase_lower:
                        phase_key = "phase2"
                    elif "phase 3" in phase_lower or "stacking" in phase_lower:
                        phase_key = "phase3"

                    if phase_key and phase_key in self.log_tab_indices:
                        if self.active_phase_key != phase_key:
                            self.active_phase_key = phase_key
                            try:
                                self.log_notebook.select(self.log_tab_indices[phase_key])
                            except Exception:
                                pass

                    self._log(f"[{phase}] {msg}", phase_key=phase_key)

                elif msg_type == "FILMSTRIP_THUMB":
                    fname, thumb_img = data
                    if fname in self.filmstrip_items:
                        tk_thumb = ImageTk.PhotoImage(thumb_img)
                        self.filmstrip_images[fname] = tk_thumb
                        item = self.filmstrip_items[fname]
                        item["thumb_lbl"].config(image=tk_thumb, text="", width=72, height=48)

                elif msg_type == "DISCARDED_FILES":
                    self._mark_discarded_files(data)

                elif msg_type == "ANALYTICS":
                    phase_num = data.get("phase")
                    now = time.time()
                    if phase_num == 1:
                        self.p1_analytics_data = data
                        if not hasattr(self, "_last_p1_draw") or (now - self._last_p1_draw > 0.15) or not data.get("is_partial"):
                            self._last_p1_draw = now
                            self._render_p1_chart()
                            try:
                                self.preview_notebook.select(1)
                            except Exception:
                                pass
                    elif phase_num == 2:
                        self.p2_analytics_data = data
                        if not hasattr(self, "_last_p2_draw") or (now - self._last_p2_draw > 0.15) or not data.get("is_partial"):
                            self._last_p2_draw = now
                            self._render_p2_chart()
                            try:
                                self.preview_notebook.select(2)
                            except Exception:
                                pass

                elif msg_type == "STEP_IMAGE":
                    img = Image.fromarray(data)
                    self._update_preview_canvas(img, status_text="Live Stack Preview")

                elif msg_type == "DONE":
                    self._log("\n✅ " + str(data))
                    self.phase_lbl.config(text="Completed Successfully")
                    self.progressbar["value"] = 100
                    self.pct_lbl.config(text="100%")
                    self._reset_ui_after_processing()
                    self._show_final_output(self.output_path_var.get().strip())
                    messagebox.showinfo("Success", "Star trail stacking finished successfully!")

                elif msg_type == "CANCELLED":
                    self._log("\n🛑 " + str(data))
                    self.phase_lbl.config(text="Cancelled by User")
                    self._reset_ui_after_processing()
                    messagebox.showwarning("Cancelled", "Star trail stacking was cancelled by user.")

                elif msg_type == "ERROR":
                    self._log("\n❌ " + str(data))
                    self.phase_lbl.config(text="Failed / Aborted")
                    self._reset_ui_after_processing()
                    messagebox.showerror("Processing Error", str(data))

        except queue.Empty:
            pass

        self.root.after(100, self._process_queue)

    def _render_p1_chart(self):
        if not HAS_MATPLOTLIB or not hasattr(self, "p1_fig") or not self.p1_analytics_data:
            return

        b_map = self.p1_analytics_data.get("brightness_map", {})
        if not b_map:
            return

        self.p1_graph_placeholder.place_forget()

        files = self.p1_analytics_data.get("files", list(b_map.keys()))
        thresh = self.p1_analytics_data.get("threshold", 1.0)
        ignored_set = set(self.p1_analytics_data.get("ignored_files", []))

        x_indices = list(range(1, len(files) + 1))
        b_vals = [b_map.get(f, 0.0) for f in files]

        ax = self.p1_ax
        ax.cla()
        ax.set_facecolor("#1A1D28")

        ax.plot(x_indices, b_vals, color="#3B82F6", linewidth=1.5, alpha=0.85, label="Frame Brightness")
        ax.axhline(y=thresh, color="#F59E0B", linestyle="--", linewidth=1.5, label=f"Cutoff Threshold ({thresh:.3f})")

        valid_x = [i for i, f in zip(x_indices, files) if f not in ignored_set]
        valid_y = [b_map.get(f, 0.0) for f in files if f not in ignored_set]
        disc_x = [i for i, f in zip(x_indices, files) if f in ignored_set]
        disc_y = [b_map.get(f, 0.0) for f in files if f in ignored_set]

        if valid_x:
            ax.scatter(valid_x, valid_y, color="#10B981", s=22, zorder=4, label=f"Kept Frames ({len(valid_x)})")
        if disc_x:
            ax.scatter(disc_x, disc_y, color="#EF4444", s=40, marker="x", zorder=5, label=f"Discarded Overexposed ({len(disc_x)})")

        ax.set_title("☀️ Phase 1: Sequence Brightness Profile & Overexposure Threshold", color="#F3F4F6", fontsize=10, fontweight="bold", pad=8)
        ax.set_xlabel("Frame Index", color="#9CA3AF", fontsize=8)
        ax.set_ylabel("Average Brightness Level", color="#9CA3AF", fontsize=8)
        ax.tick_params(colors="#9CA3AF", labelsize=8)
        ax.grid(True, color="#2A2E3D", linestyle=":", alpha=0.7)
        ax.legend(loc="upper right", facecolor="#12141C", edgecolor="#2A2E3D", labelcolor="#F3F4F6", fontsize=8)

        self.p1_canvas.draw_idle()
        self.p1_graph_status_lbl.config(
            text=f"Analyzed {len(files)} frames ({len(disc_x)} discarded)",
            fg=ACCENT_GREEN if len(disc_x) == 0 else ACCENT_RED
        )

    def _render_p2_chart(self):
        if not HAS_MATPLOTLIB or not hasattr(self, "p2_fig") or not self.p2_analytics_data:
            return

        p2 = self.p2_analytics_data
        is_partial = p2.get("is_partial", False)
        raw_x = p2.get("raw_x", [])
        raw_y = p2.get("raw_y", [])
        smooth_x = p2.get("smooth_x", [])
        smooth_y = p2.get("smooth_y", [])
        raw_rot = p2.get("raw_rot", [])
        smooth_rot = p2.get("smooth_rot", [])
        raw_h31 = p2.get("raw_h31", [])
        smooth_h31 = p2.get("smooth_h31", [])

        frames_count = max(len(raw_x), len(raw_y))
        if frames_count == 0:
            return

        self.p2_graph_placeholder.place_forget()

        x_indices = list(range(1, frames_count + 1))

        # Subplot 1: Translation Jitter (X / Y)
        ax1 = self.p2_ax1
        ax1.cla()
        ax1.set_facecolor("#1A1D28")

        if is_partial or not smooth_x or len(smooth_x) != frames_count:
            # During live scanning, plot raw cumulative displacement
            if len(raw_x) == frames_count:
                ax1.plot(x_indices, raw_x, color="#3B82F6", linewidth=1.4, label="X Shift / Motion (px)")
            if len(raw_y) == frames_count:
                ax1.plot(x_indices, raw_y, color="#A855F7", linewidth=1.4, label="Y Shift / Motion (px)")
            ax1.set_title("🎯 Phase 2: Live Camera Displacement Capture (X/Y Shift)", color="#F3F4F6", fontsize=9, fontweight="bold", pad=4)
        else:
            # Complete phase: plot residual jitter (raw - smooth)
            jitter_x = [rx - sx for rx, sx in zip(raw_x, smooth_x)]
            jitter_y = [ry - sy for ry, sy in zip(raw_y, smooth_y)]
            ax1.plot(x_indices, jitter_x, color="#3B82F6", linewidth=1.4, label="X Jitter / Wind Shift (px)")
            ax1.plot(x_indices, jitter_y, color="#A855F7", linewidth=1.4, label="Y Jitter / Wind Shift (px)")
            ax1.set_title("🎯 Phase 2: Camera Translation & Wind Jitter Capture", color="#F3F4F6", fontsize=9, fontweight="bold", pad=4)

        ax1.set_xlabel("Frame Index", color="#9CA3AF", fontsize=8)
        ax1.set_ylabel("Pixels", color="#9CA3AF", fontsize=8)
        ax1.tick_params(colors="#9CA3AF", labelsize=7)
        ax1.grid(True, color="#2A2E3D", linestyle=":", alpha=0.7)
        ax1.legend(loc="upper right", facecolor="#12141C", edgecolor="#2A2E3D", labelcolor="#F3F4F6", fontsize=7)

        # Subplot 2: Rotation & Differential Edge Shear
        ax2 = self.p2_ax2
        ax2_r = self.p2_ax2_r
        ax2.cla()
        ax2_r.cla()
        ax2.set_facecolor("#1A1D28")

        raw_shear = p2.get("raw_shear", [])
        smooth_shear = p2.get("smooth_shear", [])
        has_rot = bool(len(raw_rot) == frames_count and any(abs(r) > 0.0001 for r in raw_rot))
        has_shear = bool(len(raw_shear) == frames_count and any(abs(s) > 1e-6 for s in raw_shear))

        if not has_shear:
            ax2_r.yaxis.set_visible(False)
        else:
            ax2_r.yaxis.set_visible(True)

        if is_partial or not smooth_rot or len(smooth_rot) != frames_count:
            if has_rot:
                ax2.plot(x_indices, raw_rot, color="#06B6D4", linewidth=1.4, label="Rotation (°)")
                ax2.set_ylabel("Rotation (°)", color="#06B6D4", fontsize=8)
                ax2.tick_params(colors="#06B6D4", labelsize=7)

            if has_shear:
                target_ax = ax2_r if has_rot else ax2
                target_ax.plot(x_indices, raw_shear, color="#F59E0B", linestyle="--", linewidth=1.4, label="Differential Edge Shift / Shear")
                target_ax.set_ylabel("Differential Shear (kx)", color="#F59E0B", fontsize=8)
                target_ax.tick_params(colors="#F59E0B", labelsize=7)
        else:
            if has_rot:
                jitter_rot = [rr - sr for rr, sr in zip(raw_rot, smooth_rot)]
                ax2.plot(x_indices, jitter_rot, color="#06B6D4", linewidth=1.4, label="Rotation Wobble (°)")
                ax2.set_ylabel("Rotation (°)", color="#06B6D4", fontsize=8)
                ax2.tick_params(colors="#06B6D4", labelsize=7)

            if has_shear and len(smooth_shear) == frames_count:
                jitter_shear = [rs - ss for rs, ss in zip(raw_shear, smooth_shear)]
                target_ax = ax2_r if has_rot else ax2
                target_ax.plot(x_indices, jitter_shear, color="#F59E0B", linestyle="--", linewidth=1.4, label="Differential Edge Shear Jitter")
                target_ax.set_ylabel("Edge Shear Jitter (kx)", color="#F59E0B", fontsize=8)
                target_ax.tick_params(colors="#F59E0B", labelsize=7)

        ax2.set_title("📐 8-DOF Rotation & Differential Edge Shear / Scale", color="#F3F4F6", fontsize=9, fontweight="bold", pad=4)
        ax2.set_xlabel("Frame Index", color="#9CA3AF", fontsize=8)
        ax2.tick_params(colors="#9CA3AF", labelsize=7)
        ax2.grid(True, color="#2A2E3D", linestyle=":", alpha=0.7)
        ax2.legend(loc="upper right", facecolor="#12141C", edgecolor="#2A2E3D", labelcolor="#F3F4F6", fontsize=7)

        self.p2_canvas.draw_idle()
        status_text = f"Capturing motion across {frames_count} frames..." if is_partial else f"Captured motion across {frames_count} frames"
        self.p2_graph_status_lbl.config(text=status_text, fg=ACCENT_CYAN if is_partial else ACCENT_GREEN)

    def _clear_logs_and_output(self):
        # 1. Clear log text boxes
        for box in self.log_boxes.values():
            box.delete("1.0", tk.END)

        # 2. Reset progress indicators
        self.phase_lbl.config(text="Ready")
        self.pct_lbl.config(text="0%")
        self.progressbar["value"] = 0
        self.eta_lbl.config(text="")

        # 3. Clear output tab canvas & metadata
        self.current_output_image = None
        self.tk_output_preview = None
        self.last_generated_output = None
        self.last_generated_video = None
        self.output_status_lbl.config(text="Awaiting completion...")
        self.output_details_lbl.config(text="No output generated yet", fg=TEXT_MUTED)
        self.btn_open_video.config(state="disabled", bg=CARD_BORDER, fg=TEXT_MUTED)

        self.output_canvas.delete("all")
        w_canvas = max(1, self.output_canvas.winfo_width())
        h_canvas = max(1, self.output_canvas.winfo_height())
        self.output_placeholder = self.output_canvas.create_text(
            w_canvas / 2, h_canvas / 2,
            text="Final stacked image and video export will be displayed here upon completion",
            font=("Segoe UI", 11, "italic"), fill=TEXT_MUTED, anchor="center"
        )

        # 4. Clear discarded files styling from filmstrip if any
        self.discarded_files = set()
        self._update_filmstrip_styles()

        # 5. Clear analytics graphs
        self.p1_analytics_data = None
        self.p2_analytics_data = None
        if hasattr(self, "p1_ax"):
            self.p1_ax.cla()
            self.p1_canvas.draw_idle()
        if hasattr(self, "p2_ax1"):
            self.p2_ax1.cla()
            self.p2_ax2.cla()
            self.p2_canvas.draw_idle()

        self.p1_graph_status_lbl.config(text="Awaiting analysis...", fg=TEXT_MUTED)
        self.p1_graph_placeholder.place(relx=0.5, rely=0.5, anchor="center")
        self.p2_graph_status_lbl.config(text="Awaiting analysis...", fg=TEXT_MUTED)
        self.p2_graph_placeholder.place(relx=0.5, rely=0.5, anchor="center")

    def _show_final_output(self, output_path):
        self.last_generated_output = output_path
        if os.path.exists(output_path):
            try:
                img = Image.open(output_path)
                img = ImageOps.exif_transpose(img)
                self._update_output_canvas(img, status_text="Final Stack Image")
                w, h = img.size
                f_size_mb = os.path.getsize(output_path) / (1024 * 1024)
                self.output_details_lbl.config(
                    text=f"Saved: {os.path.basename(output_path)} ({w}x{h} px, {f_size_mb:.2f} MB)",
                    fg=ACCENT_GREEN
                )
            except Exception:
                pass

        # Check for output video
        base_out = os.path.splitext(output_path)[0]
        possible_vids = [
            f"{base_out}.mp4",
            f"{base_out}_stabilized.mp4",
            f"{base_out}_timelapse.mp4"
        ]
        found_vid = None
        for vp in possible_vids:
            if os.path.exists(vp):
                found_vid = vp
                break

        if found_vid:
            self.last_generated_video = found_vid
            self.btn_open_video.config(state="normal", bg=ACCENT_BLUE, fg="white")
        else:
            self.last_generated_video = None
            self.btn_open_video.config(state="disabled", bg=CARD_BORDER, fg=TEXT_MUTED)

        # Automatically select Final Output tab (index 3)
        try:
            self.preview_notebook.select(3)
        except Exception:
            pass

    def _open_output_folder(self):
        out_p = self.output_path_var.get().strip()
        folder = os.path.dirname(out_p) if out_p else self.src_dir_var.get().strip()
        if folder and os.path.exists(folder):
            self._open_system_path(folder)

    def _open_output_image(self):
        out_p = self.output_path_var.get().strip()
        if out_p and os.path.exists(out_p):
            self._open_system_path(out_p)

    def _open_output_video(self):
        if self.last_generated_video and os.path.exists(self.last_generated_video):
            self._open_system_path(self.last_generated_video)

    def _open_system_path(self, path):
        import subprocess
        try:
            if sys.platform == "win32":
                os.startfile(path)
            elif sys.platform == "darwin":
                subprocess.Popen(["open", path])
            else:
                subprocess.Popen(["xdg-open", path])
        except Exception as e:
            messagebox.showerror("Open Error", f"Could not open path:\n{e}")

    def _reset_ui_after_processing(self):
        self.is_processing = False
        self.cancel_requested = False
        self.start_btn.config(state="normal", bg=ACCENT_BLUE)
        self.cancel_btn.config(text="🛑 Cancel", state="disabled", bg=CARD_BORDER, fg=TEXT_MUTED)


def main():
    if HAS_TKDND:
        root = TkinterDnD.Tk()
    else:
        root = tk.Tk()

    app = StarTrailGUI(root)
    root.mainloop()


if __name__ == "__main__":
    main()
