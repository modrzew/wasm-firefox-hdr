use wasm_bindgen::prelude::*;

/// Placeholder export: returns a copy of the input bytes.
///
/// From JavaScript this takes a `Uint8Array` and returns a new `Uint8Array`.
#[wasm_bindgen]
pub fn passthrough(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_returns_input_unchanged() {
        assert_eq!(passthrough(&[0, 1, 254, 255]), vec![0, 1, 254, 255]);
    }
}
