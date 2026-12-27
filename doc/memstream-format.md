# memstream file format (`MSTRM003`)

A memstream file is a seekable, frame-by-frame recording of a block of emulated memory
(Metroid Prime on Dolphin: MEM1, 0x1800000 bytes). It is a sequence of independent **chunks**.
Each chunk holds one full **keyframe** followed by sparse XOR **deltas**, so any frame can be
reconstructed by decoding one keyframe and the deltas after it.

Implementation: `memstream/src/{format,recorder,reader}.rs`. This document describes the
layout the code reads and writes; if they disagree, the code wins.

## Conventions

- All integers are little-endian. Sizes and offsets are in bytes.
- `zstd(x)` is a standard, self-contained zstd frame of `x`. Any compression level decodes.
- Memory bytes are stored exactly as read from the emulator (big-endian guest layout). The
  format never interprets them.
- Memory offsets are offsets into the recorded block (guest `0x80000000` is offset 0).
- Frames are addressed by **sequence index** (0, 1, 2, ... in recording order). A frame's
  `frame_no` is only a label stored beside it; it need not be contiguous or monotonic.

## Overview

```text
file    := Header Chunk* Index Trailer

Header  := MAGIC                "MSTRM003"
           mem_size     u64
           page_size    u32
           shuffle      u8     0 or 1
           pad          u8     0
           group_frames u16
           key_segment  u32    0 = whole keyframe is one segment
           n_excluded   u32
           n_excluded * (start u64, end u64)    sorted, merged, half-open memory ranges

Chunk   := frame_count u32     frames in this chunk, including the keyframe
           meta_raw    u32
           meta_comp   u32
           key_comp    u32     total compressed size of all key segments
           n_groups    u32     must equal ceil((frame_count - 1) / group_frames)
           n_groups     * (raw u32, comp u32)
           n_key_segs   * (comp u32)
           zstd(meta)
           zstd(key segment) * n_key_segs
           zstd(group)       * n_groups

Index   := n u32, n * (chunk_offset u64, frame_count u32)
Trailer := index_offset u64, MAGIC        (16 bytes)
```

`n_key_segs` is not stored: it is `ceil(mem_size / S)` where `S` is `key_segment`, or
`mem_size` if `key_segment` is 0 (`key_segment` larger than `mem_size` is clamped).

`chunk_frames` (the keyframe interval) and the zstd level are writer settings and are not
stored. A reader gets each chunk's frame count from its header and the index.

A recording in progress, or cut off mid-write, is a valid sequence of chunks without an index
or trailer. `Reader::open` refuses it ("unfinished recording"); `Reader::open_unfinished`
finds the complete chunks by walking their headers. Prime Watch follows its own recordings this
way, ending a chunk early (`Recorder::cut`) when it needs the newest frames.

## Pages

Memory is divided into pages of `page_size` bytes (default 256; a multiple of 4 that divides
`mem_size`). A delta stores only the pages that changed since the previous frame. Page `i`
covers bytes `[i * page_size, (i + 1) * page_size)`.

## Chunks

Frame 0 of a chunk is the **keyframe**: the full memory image with excluded ranges zeroed.
Frames 1..N-1 are **deltas**: for every page that differs from the previous frame, the
page's bytes XOR'd with the previous frame's bytes. XOR is its own inverse, so a delta both
advances one frame (apply it to frame k-1) and rewinds one frame (apply it to frame k).

Chunks decode independently. The first `frame_no` of every chunk is absolute for that reason.

### Keyframe segments

The keyframe image is cut into pieces of `key_segment` bytes (the last may be shorter), and
each piece is its own zstd frame. Segment `j` decodes to memory offset `j * S`. They exist
only so a keyframe can be decoded on several threads. If `shuffle` is on, each page inside a
segment is shuffled (below), which is why `key_segment` must be a multiple of `page_size`.

### Meta

`zstd(meta)` decompresses to `meta_raw` bytes. It is, for every frame in the chunk in order:

```text
frame_no   zigzag varint    delta from the previous frame in the chunk; absolute for frame 0
flags      u8               bit 0 (FLAG_TORN): the frame was read while the emulator ran
                            and may contain torn pages
n_pages    varint           deltas only (not frame 0)
pages      n_pages * varint page indices, delta-coded: each is the difference from the
                            previous index in this frame (the first is the index itself)
```

Varints are LEB128 (7 bits per byte, low bits first, high bit means more). Zigzag maps a
signed value `v` to `(v << 1) ^ (v >> 63)`. Page indices within a frame are strictly
increasing.

### Groups

Delta frames are batched into groups of `group_frames` (the last group of a chunk may be
shorter). Delta `k` (k = 1..N-1) belongs to group `(k - 1) / group_frames`. A group is
`zstd` of its frames' page data, concatenated in frame order: for each changed page of each
frame, `page_size` bytes of (new XOR old). The page lists are in `meta`, not in the group.
`raw` in the group table is the decompressed size, and groups are laid out in the file in
order, directly after the key segments, so a group's file offset is the end of the previous
one.

Groups are independent zstd frames so a seek decompresses only the ones between the
current frame and the target, and several can be decompressed concurrently.

## Shuffle

If `shuffle` is 1, every stored page (in the keyframe and in groups) is byte-plane shuffled
in 4-byte words before compression: for a page of `n` bytes, `out[j * (n / 4) + i] =
in[i * 4 + j]`. Decoders undo this per page. It is off by default; on the recorded TAS data
it was slightly worse.

## Excluded ranges

Ranges listed in the header are not recorded and read back as zeros in every frame. This is
used to drop the GX FIFO and the skinning (Prime 1) or `GPUMemory` (Echoes) scratch buffers, the spare framebuffer, the
audio sample buffers and the main thread's stack (most of the changed bytes in both games, and not useful for inspection).

The recorder also zeroes the streamed audio buffers and the reverb and other aux effect buffers.
They are allocated and freed during play, so they are not listed in the header: each frame is masked before it is written.

- A page that lies entirely inside an excluded range is never stored.
- A page that is partly excluded is compared and stored with the excluded bytes zeroed.
- Deltas are computed against the previous frame **after masking**.

Header ranges are normalized: sorted by start, overlaps and touching ranges merged.

## Reading

1. Read the trailer (last 16 bytes), check its `MAGIC`, and read the index at
   `index_offset`. Sum the index's frame counts to map a sequence index to a chunk and a
   position `t` inside it.
2. If the chunk isn't the loaded one, read its header, group table, key segment table and
   meta, and parse the meta into per-frame page lists.
3. Decode the key segments into the memory buffer if the chunk was just loaded. Moving
   within a loaded chunk skips this.
4. To move from frame `c` to frame `t` in the chunk: if `t > c`, apply deltas `c+1..=t` in
   ascending order; if `t < c`, apply deltas `t+1..=c` in descending order. Applying a delta
   XORs each listed page's stored bytes into the buffer.
5. Groups that are needed are decompressed (in parallel, a thread-count's worth at a time)
   and the most recent few are kept in a cache. The reference reader keeps 8, about 40 MiB
   with default settings, so a short hop forward and back doesn't re-decompress.

Seek cost is one keyframe decode (if the chunk changes) plus the groups between the current
frame and the target. A forward step of one frame is a single page-XOR pass.

## Writing

A recorder emits a keyframe at the start of each chunk, then a delta per frame, flushing a
group every `group_frames` deltas and a chunk every `chunk_frames` frames. Keyframe segments
can be compressed in parallel; the output doesn't depend on thread count.

Writer-side settings (not stored in the file):

| Setting | Default | Notes |
|---|---|---|
| `page_size` | 256 | Larger or smaller changes size by under 1% once keyframes are fixed. |
| `chunk_frames` | 600 | Keyframe interval. Longer = smaller file, slower random seeks. |
| `group_frames` | 15 | Barely affects size or random seek time; mainly sets cache granularity. |
| `key_segment` | 1 MiB | 0 gives a ~0.5% smaller file, but a single-threaded keyframe decode. |
| `zstd_level` | 3 | Level 9 is about 5% smaller and much slower to encode. |
| `shuffle` | off | |
| `long_window` | off | zstd long-distance matching, window log 27. Gains about 1.5%. Not recorded in the file, but a reader's zstd must accept a 128 MiB window (the default limit). |
| `max_chain_bytes` | 0 (off) | Ends a chunk early once its raw delta bytes pass this. Costs size and only shortens seeks. |

## Measured on a real TAS

4400 to 5600 frames of the Metroid Prime opening, MEM1 with the render buffers excluded,
default settings:

- About 0.06 MiB per frame, around 300 MiB for 5100 frames (about 400x smaller than raw).
- A random seek takes about 12 ms with 8 decode threads, and about 32 ms with one.
- Stepping one frame costs under 0.1 ms.

## Versions

The magic is the version. `MSTRM003` is the only version the reader accepts. `MSTRM001`
and `MSTRM002` files cannot be read and need to be re-recorded.

## Related: raw capture (`MSRAW001`)

A simpler format used as test data when tuning the above: every frame independently
zstd-compressed, around 9 MiB per frame.

```text
file  := MAGIC "MSRAW001", mem_size u64, Frame*
Frame := frame_no u64, flags u8, comp_len u32, zstd(mem)
```
