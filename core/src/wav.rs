use crate::{Error, Result};

/// 44-byte RIFF header for Red Book CD audio (44.1 kHz, stereo, 16-bit PCM).
pub fn cd_header(data_len: u64) -> Result<[u8; 44]> {
    const RATE: u32 = 44_100;
    const CHANNELS: u16 = 2;
    const BITS: u16 = 16;
    const BLOCK_ALIGN: u16 = CHANNELS * (BITS / 8);

    let data = u32::try_from(data_len)
        .ok()
        .filter(|d| d.checked_add(36).is_some())
        .ok_or_else(|| Error::Parse(format!("audio track too large for WAV: {data_len} bytes")))?;

    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&CHANNELS.to_le_bytes());
    h[24..28].copy_from_slice(&RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(RATE * u32::from(BLOCK_ALIGN)).to_le_bytes());
    h[32..34].copy_from_slice(&BLOCK_ALIGN.to_le_bytes());
    h[34..36].copy_from_slice(&BITS.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    Ok(h)
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_oversize() {
        assert!(super::cd_header(u64::from(u32::MAX)).is_err());
        assert!(super::cd_header(1000).is_ok());
    }
}
