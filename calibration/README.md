# Calibration module

Development-only WebAssembly module for the Moonwater catalog workbench. It proves that a reviewed module can run in a worker, be cancelled, and be compared with a published expected file.

It is not a Moonwater scientific tool, not a biological algorithm, and not a release artifact.

## Contract `calibration-abi-v1`

The host copies input bytes and config JSON into the exported 64 KiB arena, then calls:

```text
execute(input_ptr, input_len, config_ptr, config_len) -> status
output_ptr() -> u32
output_len() -> u32
arena_ptr() -> u32
arena_len() -> u32
```

Status `0` means `output_ptr` holds canonical JSON. Status `2` is an input rejection defined by this contract. Status `3` is a config or bounds error. `op: "trap"` aborts the instance.

Config JSON requires `op`, `label`, `headBytes`, and `iterations`. Nested objects are rejected. `headHex` is the lowercase hex of the first `min(headBytes, input length)` bytes.

Build the browser module with:

```bash
cargo build --release --target wasm32-unknown-unknown --manifest-path calibration/Cargo.toml
```
