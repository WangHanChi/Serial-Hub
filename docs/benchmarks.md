# Benchmarks

Results for the throughput and latency requirements of spec §11. All numbers are measured with
pty virtual serial ports, not real USB-UARTs; on real boards add the latency of the USB-UART chip
itself (see the last section).

Rerun with `scripts/bench.sh [seconds]`, which builds in release mode and runs one test at a time.
`PROFILE=debug` uses a debug build, as CI does. The script uses ptys, so it runs only on Linux and
macOS.

## Results

Machine: Intel Core i7-8750H (6 cores, 12 threads), 16 GB RAM, Ubuntu 24.04, kernel 7.0,
rustc 1.100.1. Measured 2026-12-04.

| Item | Requirement | release | debug (CI) |
| --- | --- | --- | --- |
| Throughput: 3 boards at 375 KB/s each (3,000,000 baud) for 30 s | no data lost | about 374,875 B/s on each board; RX, `.bin` and text log all match | same |
| Write latency: write call to arrival at the other end | p99 < 10 ms | p50 1.84 ms, p99 4.12 ms, max 4.18 ms | p50 1.90 ms, p99 4.21 ms, max 4.25 ms |
| Data to screen: board output to terminal screen updated | < 50 ms | p50 0.61 ms, p99 0.98 ms, max 1.80 ms | p50 6.84 ms, p99 10.76 ms, max 13.06 ms |

All three requirements are met.

## Method

### Throughput (`three_boards_at_3mbaud_lose_nothing` in `board_engine.rs`)

- Goes through the whole `Hub`, including the log threads, which is the path the program really
  takes. Three boards, each on its own pty, run at the same time.
- Each board sends about 11 MB of fake boot messages: printable lines of 40 to 120 bytes prefixed
  with the board number and line number.
- 3,750 bytes every 10 ms, i.e. 375 KB/s. Chunks do not end at line ends, so lines split across
  chunks are tested too.
- Three checks:
  - The board's RX events match the sent data byte for byte (this is what the screen receives).
  - The `.bin` matches the sent data byte for byte.
  - The text log, without timestamps and `[SYS]` lines, has every line in order.
- The rate in the table is the sender's controlled rate, not the program's maximum; the test shows
  that nothing is lost at this rate.
- 30 seconds of data exceed the 8 MB RX ring buffer, so overwriting old data happens too.
- CI runs the full 30 seconds every time.

### Write latency (`write_latency_p99_under_10ms`)

- 300 measurements of "write 1 byte" to "the other end of the pty reads it".
- The I/O thread waits up to `IO_TIMEOUT` (4 ms) per serial read and handles writes after the
  read, so the latency falls between 0 and 4 ms; that is why the maximum is about 4.2 ms.
- The intervals between measurements are staggered. With a fixed interval the measurement locks
  onto the 4 ms read cycle and always hits the same phase; a first version of the test reported a
  false 1.0 ms that way.
- Lower latency would be possible by waking the I/O thread on writes instead of waiting for the
  read timeout. The requirement is far away, so this has not been done.

### Data to screen (`app::tests::data_reaches_the_screen_within_50ms` in `serial-hub`)

- Runs the whole app in a headless egui context with an event loop like eframe's: when egui asks
  for a repaint the UI thread is woken and runs a frame when due.
- 200 measurements of "the pty sends a line" to "a frame has run and the line is on the terminal
  screen". The path: the I/O thread reads data → notifies the GUI → the next frame takes the data,
  feeds the terminal emulator and lays it out.
- GPU drawing and display refresh are not included. With vsync that is at most one more frame,
  about 17 ms at 60 Hz; with the debug maximum of 13 ms that is still 30 ms, within 50 ms.
- The debug build is about 10× slower, mostly unoptimized egui layout. Releases are optimized.

## Not measured yet

| Item | Why / when |
| --- | --- |
| macOS numbers | the tests pass on CI's macOS runner, but the numbers were not recorded; run `scripts/bench.sh` on a Mac |
| Windows numbers | the tests use ptys, which Windows does not have |
| Real USB-UARTs | the chips add latency (the FTDI latency timer defaults to 16 ms; PL2303 and CP210x have buffers too); to be measured in the stage 7 hardware checks |
| Memory (3 boards < 300 MB), 7-day run | the stage 9 background run |
| No CPU use when idle | `idle_window_schedules_no_repaints_and_new_data_does` checks that idle frames schedule no repaint; actual CPU use is checked with Task Manager or `top` during hardware acceptance |
