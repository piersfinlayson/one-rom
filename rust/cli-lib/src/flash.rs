// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! The checks every tool makes before writing an image to a One ROM.

use onerom_app::FlashPlan;
use onerom_config::hw::Board;
use onerom_metadata::{MaybeKnown, OneromBoardSize};

use crate::device::flash_chips;
use crate::error::{Error, plan_error};
use crate::otp::check_board;

/// The plan for writing `data`, an image for `image_board`, to a board of
/// size `size`.
///
/// Fails where `data` doesn't fit, or where the board is commissioned as
/// another board, unless `force`, which warns instead. `read_commissioned`
/// is called only where `image_board` is `Some`.
pub async fn plan_write<'a>(
    data: &'a [u8],
    image_board: Option<Board>,
    size: Option<MaybeKnown<OneromBoardSize>>,
    force: bool,
    read_commissioned: impl AsyncFnOnce() -> Option<String>,
) -> Result<FlashPlan<'a>, Error> {
    if let Some(image_board) = image_board {
        check_board(read_commissioned().await.as_deref(), image_board, force)?;
    }
    FlashPlan::new(data, &flash_chips(size)).map_err(|e| plan_error(e, data.len(), size))
}
