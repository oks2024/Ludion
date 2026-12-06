//! A per-frame upload buffer kept across main frames: grown when a frame needs more, written in
//! place through the queue, never shrunk.

use std::cell::RefCell;

/// A grow-only GPU buffer that one upload site rewrites each main frame instead of allocating a
/// fresh `mapped_at_creation` buffer.
///
/// Only a main frame may write it: a pending `write_buffer` lands before the next `queue.submit`,
/// so two recorders built from one buffer before either submits would both read the last write.
pub(crate) struct ReusedBuffer {
    label: &'static str,
    usage: wgpu::BufferUsages,
    slot: RefCell<Option<wgpu::Buffer>>,
}

impl ReusedBuffer {
    /// An empty slot; `usage` gains `COPY_DST`, which the queue write needs.
    pub(crate) fn new(label: &'static str, usage: wgpu::BufferUsages) -> Self {
        Self {
            label,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            slot: RefCell::new(None),
        }
    }

    /// Writes `len` bytes at offset 0 through `fill` and returns a handle to the buffer, which may be
    /// larger than `len`: readers use explicit ranges or counts. The buffer is replaced by a larger
    /// one (`len.next_power_of_two()`, at least 256 bytes) only when `len` exceeds the held size.
    ///
    /// **The view `fill` receives is not zeroed**: it must write every byte of `0..len`. A range a
    /// later GPU copy overwrites still has to be written (with zeros) first. `len` must be a multiple
    /// of 4; a `len` of 0 writes 16 zero bytes so the buffer is never empty.
    pub(crate) fn write(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        len: u64,
        fill: impl FnOnce(wgpu::WriteOnly<'_, [u8]>),
    ) -> wgpu::Buffer {
        let size = len.max(16);
        let buffer = self.held(device, size);
        let mut view = queue
            .write_buffer_with(
                &buffer,
                0,
                wgpu::BufferSize::new(size).expect("size is at least 16"),
            )
            .expect("the write lies inside the held buffer, which carries COPY_DST");
        if len == 0 {
            view.slice(..).fill(0);
        } else {
            fill(view.slice(..));
        }
        drop(view);
        buffer
    }

    /// Writes only the given `(offset, bytes)` spans of `0..len` and returns a handle to the buffer,
    /// grown by the same rule as [`write`](Self::write). Every other byte of `0..len` is **left as it
    /// was**: the caller guarantees a GPU copy covers each before any pass reads it. Offsets and span
    /// lengths must be multiples of 4; a `len` of 0 writes 16 zero bytes like `write`. Adjacent spans
    /// (the next offset is the previous end) are staged as one write.
    pub(crate) fn write_spans<'a>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        len: u64,
        spans: impl IntoIterator<Item = (u64, &'a [u8])>,
    ) -> wgpu::Buffer {
        let buffer = self.held(device, len.max(16));
        if len == 0 {
            queue.write_buffer(&buffer, 0, &[0; 16]);
            return buffer;
        }
        // Adjacent spans coalesce into one staged write per run.
        let mut run: Option<(u64, u64, Vec<&[u8]>)> = None;
        let flush = |(start, run_len, parts): (u64, u64, Vec<&[u8]>)| {
            let mut view = queue
                .write_buffer_with(
                    &buffer,
                    start,
                    wgpu::BufferSize::new(run_len).expect("a run holds at least one byte"),
                )
                .expect("the run lies inside the held buffer, which carries COPY_DST");
            let mut at = 0;
            for part in parts {
                let end = at + part.len() as u64;
                view.slice(at as usize..end as usize).copy_from_slice(part);
                at = end;
            }
        };
        for (offset, bytes) in spans {
            debug_assert!(
                offset % 4 == 0 && bytes.len() % 4 == 0,
                "a span is 4-byte aligned"
            );
            debug_assert!(offset + bytes.len() as u64 <= len, "a span lies inside len");
            if bytes.is_empty() {
                continue;
            }
            match &mut run {
                Some((start, run_len, parts)) if *start + *run_len == offset => {
                    *run_len += bytes.len() as u64;
                    parts.push(bytes);
                }
                _ => {
                    if let Some(done) = run.replace((offset, bytes.len() as u64, vec![bytes])) {
                        flush(done);
                    }
                }
            }
        }
        if let Some(done) = run {
            flush(done);
        }
        buffer
    }

    /// The held buffer if it fits `size` bytes, else a larger replacement.
    fn held(&self, device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        let mut slot = self.slot.borrow_mut();
        match slot.as_ref() {
            Some(held) if held.size() >= size => held.clone(),
            _ => {
                let grown = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(self.label),
                    size: size.next_power_of_two().max(256),
                    usage: self.usage,
                    mapped_at_creation: false,
                });
                *slot = Some(grown.clone());
                grown
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ReusedBuffer;
    use crate::Renderer;

    fn read_back(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src: &wgpu::Buffer,
        len: u64,
    ) -> Vec<u8> {
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("reused buffer readback"),
            size: len,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_buffer_to_buffer(src, 0, &staging, 0, len);
        queue.submit(Some(encoder.finish()));
        let (tx, rx) = std::sync::mpsc::channel();
        staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("device poll");
        rx.recv().expect("map callback").expect("map succeeds");
        staging
            .slice(..)
            .get_mapped_range()
            .expect("mapped")
            .to_vec()
    }

    fn pattern(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
            .collect()
    }

    /// A smaller write reuses the held buffer, a larger one grows it, and the bytes read back are
    /// exactly what `fill` wrote.
    #[test]
    fn needs_gpu_a_reused_buffer_keeps_its_slot_grows_on_demand_and_holds_the_written_bytes() {
        let r = match Renderer::new() {
            Ok(r) => r,
            Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
                eprintln!("SKIPPED the reused buffer test: no GPU adapter");
                return;
            }
            Err(d) => panic!("renderer init failed: {d:?}"),
        };
        let (device, queue) = (r.gpu().device(), r.gpu().queue());
        let reused = ReusedBuffer::new("reused buffer test", wgpu::BufferUsages::COPY_SRC);
        let write = |data: &[u8]| {
            reused.write(device, queue, data.len() as u64, |mut view| {
                view.copy_from_slice(data);
            })
        };

        let first = write(&pattern(400, 1));
        assert_eq!(first.size(), 512);
        assert_eq!(read_back(device, queue, &first, 400), pattern(400, 1));

        let smaller = write(&pattern(64, 7));
        assert_eq!(smaller, first, "a smaller write reuses the held buffer");
        assert_eq!(read_back(device, queue, &smaller, 64), pattern(64, 7));

        let larger = write(&pattern(1200, 3));
        assert_ne!(larger, first, "a larger write grows into a new buffer");
        assert_eq!(larger.size(), 2048);
        assert_eq!(read_back(device, queue, &larger, 1200), pattern(1200, 3));

        let empty = reused.write(device, queue, 0, |_| {
            unreachable!("an empty write fills zeros")
        });
        assert_eq!(empty, larger);
        assert_eq!(read_back(device, queue, &empty, 16), vec![0; 16]);
    }

    /// `write_spans` replaces only its spans (adjacent ones as one run); every other byte keeps the earlier write.
    #[test]
    fn needs_gpu_write_spans_leaves_the_bytes_outside_its_spans_untouched() {
        let r = match Renderer::new() {
            Ok(r) => r,
            Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
                eprintln!("SKIPPED the write_spans test: no GPU adapter");
                return;
            }
            Err(d) => panic!("renderer init failed: {d:?}"),
        };
        let (device, queue) = (r.gpu().device(), r.gpu().queue());
        let reused = ReusedBuffer::new("reused buffer spans", wgpu::BufferUsages::COPY_SRC);
        let old = pattern(400, 1);
        reused.write(device, queue, 400, |mut view| view.copy_from_slice(&old));

        let (a, b, c) = (pattern(40, 9), pattern(16, 5), pattern(16, 3));
        let buffer = reused.write_spans(
            device,
            queue,
            400,
            [
                (8u64, a.as_slice()),
                (200, b.as_slice()),
                (216, c.as_slice()),
                (300, &[][..]),
            ],
        );
        let mut expected = old;
        expected[8..48].copy_from_slice(&a);
        expected[200..216].copy_from_slice(&b);
        expected[216..232].copy_from_slice(&c);
        assert_eq!(read_back(device, queue, &buffer, 400), expected);
    }
}
