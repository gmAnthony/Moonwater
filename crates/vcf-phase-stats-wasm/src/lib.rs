//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry point for `moonwater.vcf-phase-stats`.
//!
//! Zero external dependencies, `#![forbid(unsafe_code)]`, 0 WASM host imports (`{}`).

#![forbid(unsafe_code)]

use moonwater_vcf_phase_stats::{
    compute_phase_stats_bytes, parse_config, Error, Limits, VcfPhaseStatsStream,
};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

pub const STREAM_PORT_ORDER: &[&str] = &["variants"];

pub fn execute_vcf_phase_stats(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let summary =
        compute_phase_stats_bytes(input, &config, &Limits::default()).map_err(map_error)?;
    Ok(summary.to_canonical_json())
}

struct VcfPhaseStatsStreamSession {
    stream: Option<VcfPhaseStatsStream>,
    ended: bool,
}

impl StreamSession for VcfPhaseStatsStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "variants" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.vcf-phase-stats"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `variants` has already reached EOF"))?;
        stream.push(chunk).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "variants" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.vcf-phase-stats"
            )));
        }
        if self.ended {
            return Err(AbiError::config("port `variants` has already reached EOF"));
        }
        self.ended = true;
        Ok(())
    }

    fn finish(mut self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `variants` has not ended",
            ));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming session already finished"))?;
        let summary = stream.finish().map_err(map_error)?;
        out.extend_from_slice(&summary.to_canonical_json());
        Ok(())
    }
}

pub fn begin_vcf_phase_stats_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        usize::try_from(meta.effective_max_line_bytes()).unwrap_or(usize::MAX),
        usize::try_from(meta.effective_max_records()).unwrap_or(usize::MAX),
    );
    let stream = VcfPhaseStatsStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(VcfPhaseStatsStreamSession {
        stream: Some(stream),
        ended: false,
    }))
}

fn map_error(err: Error) -> AbiError {
    if err.is_config() {
        AbiError::config(err.to_string())
    } else if err.is_limit() {
        AbiError::limit(err.kind_name(), err.to_string())
    } else {
        AbiError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    }
}

export_moonwater_abi_v1!(execute_vcf_phase_stats);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_vcf_phase_stats_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_OK,
    };

    const SAMPLE_VCF: &[u8] = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|1:100\n",
        "chr1\t1100\t.\tC\tT\t50\tPASS\t.\tGT:PS\t1|0:100\n",
    )
    .as_bytes();

    #[test]
    fn stream_matches_abi_v1_across_chunks() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["variants"]"#);
        let oneshot = execute_vcf_phase_stats(SAMPLE_VCF, b"{}").unwrap();

        for chunk in [1usize, 7, 67, 4096] {
            assert_eq!(
                stream_begin_slice(
                    STREAM_PORT_ORDER,
                    b"{}",
                    b"{}",
                    begin_vcf_phase_stats_stream
                ),
                STATUS_OK
            );
            for c in SAMPLE_VCF.chunks(chunk) {
                assert_eq!(stream_push_slice(b"variants", c), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"variants"), STATUS_OK);
            assert_eq!(stream_finish_abi(), STATUS_OK);
            assert_eq!(output_bytes(), oneshot, "chunk={chunk}");
        }
    }

    #[test]
    fn maps_config_input_limit_and_port_order_errors() {
        use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT};

        assert_eq!(
            execute_vcf_phase_stats(SAMPLE_VCF, b"{\"bad\":1}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        let two_samples = concat!(
            "##fileformat=VCFv4.2\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n",
            "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|1:100\t0|1:100\n",
        )
        .as_bytes();
        assert_eq!(
            execute_vcf_phase_stats(two_samples, b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );

        let bad_ps = concat!(
            "##fileformat=VCFv4.2\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
            "chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|1:+100\n",
        )
        .as_bytes();
        assert_eq!(
            execute_vcf_phase_stats(bad_ps, b"{}").unwrap_err().status,
            STATUS_INPUT
        );

        let mut bad_utf8 = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\nchr1\t100\t.\tA\tG\t50\tPASS\tN=".to_vec();
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        bad_utf8.extend_from_slice(b"\tGT:PS\t0|1:100\n");
        assert_eq!(
            execute_vcf_phase_stats(&bad_utf8, b"{}")
                .unwrap_err()
                .status,
            STATUS_INPUT
        );

        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                br#"{"maxRecords":1}"#,
                begin_vcf_phase_stats_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"variants", SAMPLE_VCF), STATUS_LIMIT);

        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                b"{}",
                begin_vcf_phase_stats_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"bogus", b"x"), STATUS_CONFIG);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);
    }
}
