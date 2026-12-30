//! WebAssembly `moonwater-abi-v2` + `moonwater-stream-v1` entry point for
//! `moonwater.mod-pileup-to-features`.

#![forbid(unsafe_code)]

use moonwater_mod_pileup_to_features::{
    parse_config, project, Config, Error, Limits, ModPileupToFeaturesStream,
};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_MANIFEST_FEATURES: usize = 500_000;
const WASM_MAX_PILEUP_RECORDS: usize = 5_000_000;

/// Declared `moonwater-stream-v1` port ingestion order (`manifest` first, then `pileup`).
pub const STREAM_PORT_ORDER: &[&str] = &["manifest", "pileup"];

pub fn execute_mod_pileup_to_features(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut manifest: Option<&[u8]> = None;
    let mut pileup: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "manifest" => {
                if manifest.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `manifest`"));
                }
            }
            "pileup" => {
                if pileup.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `pileup`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.mod-pileup-to-features (expected `manifest` and `pileup`)"
                )));
            }
        }
    }

    let manifest_bytes = manifest.ok_or_else(|| {
        AbiError::config(
            "missing required input port `manifest` for moonwater.mod-pileup-to-features",
        )
    })?;
    let pileup_bytes = pileup.ok_or_else(|| {
        AbiError::config(
            "missing required input port `pileup` for moonwater.mod-pileup-to-features",
        )
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_LINE_BYTES,
        WASM_MAX_MANIFEST_FEATURES,
        WASM_MAX_PILEUP_RECORDS,
    );
    let result = project(manifest_bytes, pileup_bytes, &config, &limits).map_err(map_error)?;
    Ok(result.to_output_bytes(&config))
}

struct ModPileupToFeaturesSession {
    config: Config,
    stream: ModPileupToFeaturesStream,
}

impl StreamSession for ModPileupToFeaturesSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "manifest" => self.stream.push_manifest(chunk).map_err(map_error)?,
            "pileup" => self.stream.push_pileup(chunk).map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.mod-pileup-to-features"
                )));
            }
        }
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "manifest" => self.stream.end_manifest().map_err(map_error)?,
            "pileup" => self.stream.end_pileup().map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.mod-pileup-to-features"
                )));
            }
        }
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let cfg = self.config;
        let result = self.stream.finish().map_err(map_error)?;
        out.extend_from_slice(&result.to_output_bytes(&cfg));
        Ok(())
    }
}

pub fn begin_mod_pileup_to_features_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        usize::try_from(meta.effective_max_line_bytes()).unwrap_or(usize::MAX),
        usize::try_from(meta.effective_max_records()).unwrap_or(usize::MAX),
        WASM_MAX_PILEUP_RECORDS,
    );
    let stream = ModPileupToFeaturesStream::new(config.clone(), limits).map_err(map_error)?;
    Ok(Box::new(ModPileupToFeaturesSession { config, stream }))
}

fn map_error(err: Error) -> AbiError {
    if err.is_config() {
        AbiError::config(err.to_string())
    } else if err.is_limit() {
        AbiError::limit(err.kind_name(), err.to_string())
    } else {
        AbiError::input(err.kind_name(), err.to_string(), err.line(), None)
    }
}

export_moonwater_abi_v2!(execute_mod_pileup_to_features);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_mod_pileup_to_features_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_OK,
    };

    const MANIFEST: &[u8] =
        b"chr1\t10\t12\tcg0001\nchr1\t14\t18\tcg0002\nchr2\t100\t102\tcg_miss\n";
    const PILEUP: &[u8] =
        b"chr1\t10\t11\t1.000000\t2\t2\t0\t+\nchr1\t11\t12\t0.500000\t2\t1\t1\t-\nchr1\t15\t16\t0.500000\t2\t1\t1\t-\n";

    #[test]
    fn stream_matches_abi_v2_across_chunk_sizes() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["manifest","pileup"]"#);
        let single =
            execute_mod_pileup_to_features(&[("manifest", MANIFEST), ("pileup", PILEUP)], b"{}")
                .unwrap();
        for chunk in [1usize, 7, 67, 4096] {
            assert_eq!(
                stream_begin_slice(
                    STREAM_PORT_ORDER,
                    b"{}",
                    b"{}",
                    begin_mod_pileup_to_features_stream
                ),
                STATUS_OK
            );
            for c in MANIFEST.chunks(chunk) {
                assert_eq!(stream_push_slice(b"manifest", c), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"manifest"), STATUS_OK);
            for c in PILEUP.chunks(chunk) {
                assert_eq!(stream_push_slice(b"pileup", c), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"pileup"), STATUS_OK);
            assert_eq!(stream_finish_abi(), STATUS_OK);
            assert_eq!(output_bytes(), single, "chunk={chunk}");
        }
    }
}
