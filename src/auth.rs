// Bluetooth Core 6.2, Vol 2 Part H §6.1–6.2. RCSP uses fixed SDK
// parameters here; BlueZ authenticates and encrypts the paired link separately.
const LINK_KEY: [u8; 16] = [
    0x06, 0x77, 0x5f, 0x87, 0x91, 0x8d, 0xd4, 0x23, 0x00, 0x5d, 0xf1, 0xd8, 0xcf, 0x0c, 0x14, 0x2b,
];
const SALT: [u8; 6] = [0x11, 0x22, 0x33, 0x33, 0x22, 0x11];
const OFFSET: [u8; 8] = [233, 229, 223, 193, 179, 167, 149, 131];
const SHUFFLE: [usize; 16] = [8, 11, 12, 15, 2, 1, 6, 5, 10, 9, 14, 13, 0, 7, 4, 3];
const XOR_COLUMN: [bool; 4] = [true, false, false, true];

const fn tables() -> ([u8; 256], [u8; 256]) {
    let (mut exp, mut log) = ([0; 256], [0; 256]);
    let mut value = 1u16;
    let mut i = 0;
    while i < 256 {
        exp[i] = value as u8;
        log[value as u8 as usize] = i as u8;
        value = value * 45 % 257;
        i += 1;
    }
    (exp, log)
}
const BOXES: ([u8; 256], [u8; 256]) = tables();

fn mix(value: u8, other: u8, xor: bool) -> u8 {
    if xor {
        value ^ other
    } else {
        value.wrapping_add(other)
    }
}

fn safer(key: [u8; 16], input: [u8; 16], prime: bool) -> [u8; 16] {
    let mut schedule = [0u8; 17];
    schedule[..16].copy_from_slice(&key);
    schedule[16] = key.into_iter().fold(0, |sum, value| sum ^ value);
    let mut keys = [[0u8; 16]; 17];
    keys[0] = key;
    let (exp, log) = &BOXES;
    for (round_key, bytes) in keys.iter_mut().enumerate().skip(1) {
        schedule
            .iter_mut()
            .for_each(|value| *value = value.rotate_left(3));
        for (column, byte) in bytes.iter_mut().enumerate() {
            let bias = exp[exp[(17 * (round_key + 1) + column + 1) % 256] as usize];
            *byte = schedule[(round_key + column) % 17].wrapping_add(bias);
        }
    }

    let mut block = input;
    for (round, keys) in keys[..16].chunks_exact(2).enumerate() {
        for (column, byte) in block.iter_mut().enumerate() {
            let xor = XOR_COLUMN[column % 4];
            if prime && round == 2 {
                *byte = mix(*byte, input[column], xor);
            }
            let index = mix(*byte, keys[0][column], xor) as usize;
            let substituted = if xor { exp[index] } else { log[index] };
            *byte = mix(substituted, keys[1][column], !xor);
        }
        for layer in 0..4 {
            for pair in block.chunks_exact_mut(2) {
                pair[1] = pair[1].wrapping_add(pair[0]);
                pair[0] = pair[0].wrapping_add(pair[1]);
            }
            if layer < 3 {
                block = SHUFFLE.map(|index| block[index]);
            }
        }
    }
    std::array::from_fn(|column| mix(block[column], keys[16][column], XOR_COLUMN[column % 4]))
}

pub fn proof(challenge: [u8; 16]) -> [u8; 16] {
    let encrypted = safer(LINK_KEY, challenge, false);
    let combined = std::array::from_fn(|i| (encrypted[i] ^ challenge[i]).wrapping_add(SALT[i % 6]));
    let offset_key =
        std::array::from_fn(|i| mix(LINK_KEY[i], OFFSET[i % 8], (i % 2 == 1) ^ (i >= 8)));
    safer(offset_key, combined, true)
}
