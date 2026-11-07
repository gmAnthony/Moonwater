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

    /// Empty the buffers, keeping their capacity.
    pub fn clear(&mut self) {
        self.header.clear();
        self.seq.clear();
        self.qual.clear();
    }
}
