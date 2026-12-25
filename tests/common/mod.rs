// SPDX-License-Identifier: Apache-2.0
pub fn atom(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let size = ((body.len() + 8) as u32).to_be_bytes();
    [size.as_slice(), tag, body].concat()
}

pub fn heif(brand: &[u8; 4]) -> Vec<u8> {
    let ftyp = atom(b"ftyp", &[brand.as_slice(), b"\0\0\0\0mif1"].concat());
    let mdat = atom(b"mdat", b"image");
    let mut loc = vec![0, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 0, 0, 1];
    loc.extend_from_slice(&((ftyp.len() + 8) as u32).to_be_bytes());
    loc.extend_from_slice(&5u32.to_be_bytes());
    let entry = atom(b"infe", b"\x02\0\0\0\0\x01\0\0hvc1\0");
    let iinf = atom(b"iinf", &[b"\0\0\0\0\0\x01".as_slice(), &entry].concat());
    let pitm = atom(b"pitm", b"\0\0\0\0\0\x01");
    let meta = atom(
        b"meta",
        &[vec![0; 4], pitm, iinf, atom(b"iloc", &loc)].concat(),
    );
    [ftyp, mdat, meta].concat()
}
