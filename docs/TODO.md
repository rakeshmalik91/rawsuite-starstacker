# TODO list

---

* Pick feature, enhancements, fixes from here.
* Only for AGENTS: Do not add any new details here. only use this for checking/unchecking the TODO list. Or any correction, if required

---

### 01-12-2026

- [ ] to check feasibility to have output DNG, preserving actual sensor data

### 30-11-2026

- [x] stuck at analysing jitter 1/120 images. test folder S:\2025-09-19 - Iceland\Time Lapse\2025-09-27 - Hali Country TL2
- [x] create debug logs in user setting folder
- [x] switch to phase 2 or phase 3 tabs wwhen they start (only if enabled). hide these tabs unless enabled
- [x] alwways start the app at preview tab
- [x] show progress for loading data instead of black screen

### 28-11-2026

- [x] BUG: for 900+ image stacking: Error processing DSC08326.ARW: b'Libraw internal mempool overflowed'
- [x] migrate to rust from python
    - [x] replicate build-all.bat to all 3 repo, and include all 3 apps to be built
    - [x] Video export unavailable: Encoding video frame: OpenH264 encountered an error. Native:0. Decoding State:0. User Message:Some("Encoder max resolution 3840x2160 horizontal or 2160x3840 vertical"). Backtraces enabled.
    - [x] disable stabilization and brightness filter by default
    - [x] allow stacking with frame limit on gui
