//! Loader misses are ordinary metadata checks, independent of the installed File version.
use super::*;

#[test]
fn readonly_fd_rejects_missing_symbols_and_non_image_addresses() {
    // A live stack object has an address but belongs to no loaded provider.
    let mut local = 0_u8;
    let data = ptr::from_mut(&mut local).cast::<c_void>().cast_const();
    for symbol in [ptr::null(), data] {
        assert_eq!(image(symbol).err(), Some(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER));
    }
}

#[test]
fn readonly_fd_rejects_missing_image_name_before_open() {
    assert_eq!(
        require_image_name(ptr::null()),
        Err(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER)
    );
}
