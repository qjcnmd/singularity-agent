use std::fs::File;
use std::path::Path;

use tokio_util::sync::CancellationToken;

use super::registry::{ABORTED_MESSAGE, ToolExecution, error_result};

pub(super) fn load_image(full_path: &Path, display_path: &str, signal: &CancellationToken) -> ToolExecution {
    if signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    let file = match File::open(full_path) {
        Ok(file) => file,
        Err(error) => return error_result(format!("Could not read file: {display_path}. {error}")),
    };
    let image = match crate::image::InputImage::read(full_path, file) {
        Ok(image) => image,
        Err(error) => return error_result(error),
    };
    if signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    let mut result = ToolExecution::text(format!(
        "Read image: {display_path} ({} × {})",
        image.attachment.width, image.attachment.height
    ));
    result.images.push(image);
    result
}
