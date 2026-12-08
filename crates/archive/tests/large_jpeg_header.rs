#[test]
fn jpeg_dimensions_after_a_large_color_profile_are_found() {
    let mut jpeg = vec![0xff, 0xd8];
    for _ in 0..9 {
        jpeg.extend([0xff, 0xe2, 0xff, 0xff]);
        jpeg.resize(jpeg.len() + 65_533, 0);
    }
    // SOF0: 3541 x 2508, one component
    jpeg.extend([
        0xff, 0xc0, 0, 11, 8, 0x0d, 0xd5, 0x09, 0xcc, 1, 1, 0x11, 0, 0xff, 0xd9,
    ]);
    jpeg.resize(jpeg.len() + 1024, 0);
    let header = komga_archive::probe_image_reader(jpeg.as_slice())
        .unwrap()
        .unwrap();
    assert_eq!((header.width, header.height), (Some(2508), Some(3541)));
}
