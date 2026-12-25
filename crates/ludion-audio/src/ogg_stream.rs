//! An Ogg Vorbis file read packet by packet: lewton's `inside_ogg::OggStreamReader`, with each
//! header checked before lewton parses it.
//!
//! lewton reads new headers from a chained file in the middle of playback, out of reach of any
//! check made at open. Here they are checked first, a joined stream is read from its first packet
//! as if it stood alone, and one the engine does not take on ends the track where it starts.
//! Packets of a multiplexed stream are skipped, as in lewton.

use std::io::{Read, Seek};

use lewton::VorbisError;
use lewton::audio::{PreviousWindowRight, read_audio_packet_generic};
use lewton::header::{
    IdentHeader, SetupHeader, read_header_comment, read_header_ident, read_header_setup,
};
use lewton::samples::Samples;
use ogg::{OggReadError, Packet, PacketReader};

use crate::ogg_guard;

/// Why a stream cannot be read, or read on.
pub(crate) enum StreamError {
    /// The engine does not take the file; the text says why.
    Refused(String),
    /// The decoder could not read it.
    Unreadable(VorbisError),
}

impl From<OggReadError> for StreamError {
    fn from(error: OggReadError) -> Self {
        Self::Unreadable(error.into())
    }
}

pub(crate) struct VorbisStream<T: Read + Seek> {
    packets: PacketReader<T>,
    ident: IdentHeader,
    setup: SetupHeader,
    window: PreviousWindowRight,
    serial: u32,
    /// Frames decoded up to here, counted as the pages' granule positions count them.
    position: Option<u64>,
    /// Whether the stream's last packet was read.
    ended: bool,
    /// Streams joined so far.
    joined: u32,
    /// Why the track ends before the file does; nothing more is read once set.
    cut: Option<String>,
}

fn unreadable(error: impl Into<VorbisError>) -> StreamError {
    StreamError::Unreadable(error.into())
}

/// The next packet of stream `serial`, which must exist.
fn header<T: Read + Seek>(
    packets: &mut PacketReader<T>,
    serial: u32,
) -> Result<Packet, StreamError> {
    let mut packet = packets.read_packet_expected()?;
    while packet.stream_serial() != serial {
        packet = packets.read_packet_expected()?;
    }
    Ok(packet)
}

/// The comment and setup headers that follow `ident`, each checked before lewton parses it; the
/// serial of the setup packet and whether it ends its stream.
fn setup_after(
    ident: &IdentHeader,
    mut next: impl FnMut() -> Result<Packet, StreamError>,
) -> Result<(SetupHeader, u32, bool), StreamError> {
    let comment = next()?;
    ogg_guard::comment_header(&comment.data).map_err(StreamError::Refused)?;
    read_header_comment(&comment.data).map_err(unreadable)?;

    let setup = next()?;
    ogg_guard::setup_header(&setup.data).map_err(StreamError::Refused)?;
    let (serial, ended) = (setup.stream_serial(), setup.last_in_stream());
    let setup = read_header_setup(
        &setup.data,
        ident.audio_channels,
        (ident.blocksize_0, ident.blocksize_1),
    )
    .map_err(unreadable)?;
    Ok((setup, serial, ended))
}

impl<T: Read + Seek> VorbisStream<T> {
    /// Reads the three headers.
    pub(crate) fn open(reader: T) -> Result<Self, StreamError> {
        let mut packets = PacketReader::new(reader);
        let first = packets.read_packet_expected()?;
        let ident = read_header_ident(&first.data).map_err(unreadable)?;
        let serial = first.stream_serial();

        let (setup, _, ended) = setup_after(&ident, || header(&mut packets, serial))?;

        packets.delete_unread_packets();
        Ok(Self {
            packets,
            ident,
            setup,
            window: PreviousWindowRight::new(),
            serial,
            position: None,
            ended,
            joined: 0,
            cut: None,
        })
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        self.ident.audio_sample_rate
    }

    pub(crate) fn channels(&self) -> u8 {
        self.ident.audio_channels
    }

    pub(crate) fn position(&self) -> Option<u64> {
        self.position
    }

    pub(crate) fn cut(&self) -> Option<&str> {
        self.cut.as_deref()
    }

    pub(crate) fn joined(&self) -> u32 {
        self.joined
    }

    /// Takes on the stream that `first` begins.
    fn join(&mut self, first: &Packet) -> Result<(), StreamError> {
        let ident = read_header_ident(&first.data).map_err(unreadable)?;
        let (rate, channels) = (self.sample_rate(), self.channels());
        if (ident.audio_sample_rate, ident.audio_channels) != (rate, channels) {
            return Err(StreamError::Refused(format!(
                "a joined stream is {} Hz with {} channels after {rate} Hz with {channels}",
                ident.audio_sample_rate, ident.audio_channels
            )));
        }
        let packets = &mut self.packets;
        let (setup, serial, ended) = setup_after(&ident, || Ok(packets.read_packet_expected()?))?;
        (self.ident, self.setup, self.serial) = (ident, setup, serial);
        self.window = PreviousWindowRight::new();
        (self.position, self.ended) = (None, ended);
        self.joined += 1;
        Ok(())
    }

    fn next_audio_packet(&mut self) -> Result<Option<Packet>, StreamError> {
        while self.cut.is_none() {
            // Once: clearing again would drop the unread packets of a page.
            if std::mem::take(&mut self.ended) {
                // The reader would refuse the first page of a stream that reuses a serial number.
                self.packets.delete_unread_packets();
            }
            let Some(packet) = self.packets.read_packet()? else {
                break;
            };
            // A multiplexed stream begins among the headers; one that begins here is chained.
            if !packet.first_in_stream() {
                if packet.stream_serial() == self.serial {
                    self.ended |= packet.last_in_stream();
                    return Ok(Some(packet));
                }
            } else if let Err(error) = self.join(&packet) {
                self.cut = Some(match error {
                    StreamError::Refused(cause) => cause,
                    StreamError::Unreadable(error) => {
                        format!("a joined stream's headers are not readable ({error})")
                    }
                });
            }
        }
        Ok(None)
    }

    /// The next packet's samples, or `None` at the end of the stream.
    pub(crate) fn next_packet<S: Samples>(&mut self) -> Result<Option<S>, StreamError> {
        let Some(packet) = self.next_audio_packet()? else {
            return Ok(None);
        };
        let mut decoded: S =
            read_audio_packet_generic(&self.ident, &self.setup, &packet.data, &mut self.window)
                .map_err(unreadable)?;
        // The last packet of a stream is cut to the page's granule position.
        if let (Some(position), true) = (self.position, packet.last_in_stream()) {
            decoded.truncate(packet.absgp_page().saturating_sub(position) as usize);
        }
        if packet.last_in_page() {
            self.position = Some(packet.absgp_page());
        } else if let Some(position) = &mut self.position {
            *position += decoded.num_samples() as u64;
        }
        Ok(Some(decoded))
    }
}
