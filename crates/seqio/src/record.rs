//! Owned record types. Bytes are kept as read; nothing assumes UTF-8.

/// One FASTA record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FastaRecord {
    /// Header line after `>`, without the line break.
    pub header: Vec<u8>,
    /// Sequence with line breaks removed.
    pub seq: Vec<u8>,
}

/// One FASTQ record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FastqRecord {
    /// Header line after `@`, without the line break.
    pub header: Vec<u8>,
    /// Sequence bytes.
    pub seq: Vec<u8>,
    /// Raw quality bytes, the same length as `seq`. No Phred offset is applied.
    pub qual: Vec<u8>,
}

/// Split a header at its first space or tab.
fn split_header(header: &[u8]) -> (&[u8], Option<&[u8]>) {
    match header.iter().position(|&b| b == b' ' || b == b'\t') {
        Some(i) => (&header[..i], Some(&header[i + 1..])),
        None => (header, None),
    }
}

macro_rules! header_helpers {
    ($t:ty) => {
        impl $t {
            /// Header bytes before the first space or tab.
            pub fn id(&self) -> &[u8] {
                split_header(&self.header).0
            }

            /// Header bytes after the first space or tab, if there is one.
            pub fn description(&self) -> Option<&[u8]> {
                split_header(&self.header).1
            }
        }
    };
}

header_helpers!(FastaRecord);
header_helpers!(FastqRecord);

impl FastaRecord {
    pub fn new(header: impl Into<Vec<u8>>, seq: impl Into<Vec<u8>>) -> Self {
        FastaRecord {
            header: header.into(),
            seq: seq.into(),
        }
    }

    /// Empty the buffers, keeping their capacity.
    pub fn clear(&mut self) {
        self.header.clear();
        self.seq.clear();
    }
}

/// Borrowed view of one validated FASTQ record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastqRecordRef<'a> {
    /// Header line after `@`, without the line break.
    pub header: &'a [u8],
    /// Sequence bytes (validated printable ASCII `0x21..=0x7E`).
    pub seq: &'a [u8],
    /// Raw quality bytes, the same length as `seq` (validated printable ASCII `0x21..=0x7E`).
    pub qual: &'a [u8],
}

impl<'a> FastqRecordRef<'a> {
    /// Header bytes before the first space or tab.
    #[inline]
    pub fn id(&self) -> &'a [u8] {
        split_header(self.header).0
    }

    /// Header bytes after the first space or tab, if there is one.
    #[inline]
    pub fn description(&self) -> Option<&'a [u8]> {
        split_header(self.header).1
    }

    /// Copy the borrowed slices into an owned [`FastqRecord`].
    pub fn to_owned(&self) -> FastqRecord {
        FastqRecord {
            header: self.header.to_vec(),
            seq: self.seq.to_vec(),
            qual: self.qual.to_vec(),
        }
    }
}

impl FastqRecord {
    pub fn new(
        header: impl Into<Vec<u8>>,
        seq: impl Into<Vec<u8>>,
        qual: impl Into<Vec<u8>>,
    ) -> Self {
        FastqRecord {
            header: header.into(),
            seq: seq.into(),
            qual: qual.into(),
        }
    }

    /// Borrow this record as a [`FastqRecordRef`].
    #[inline]
    pub fn as_ref(&self) -> FastqRecordRef<'_> {
        FastqRecordRef {
            header: &self.header,
            seq: &self.seq,
            qual: &self.qual,
        }
    }

    /// Empty the buffers, keeping their capacity.
    pub fn clear(&mut self) {
        self.header.clear();
        self.seq.clear();
        self.qual.clear();
    }
}
