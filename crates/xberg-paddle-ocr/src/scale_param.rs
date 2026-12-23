#[derive(Debug)]
pub struct ScaleParam {
    pub src_width: u32,
    pub src_height: u32,
    pub dst_width: u32,
    pub dst_height: u32,
    pub scale_width: f32,
    pub scale_height: f32,
}

impl ScaleParam {
    pub fn new(
        src_width: u32,
        src_height: u32,
        dst_width: u32,
        dst_height: u32,
        scale_width: f32,
        scale_height: f32,
    ) -> Self {
        Self {
            src_width,
            src_height,
            dst_width,
            dst_height,
            scale_width,
            scale_height,
        }
    }

    /// Ties go to the even multiple, matching Python's `round` in PaddleOCR's `DetResizeForTest`. ~keep
    fn nearest_multiple_of_32(side: u32) -> u32 {
        ((side as f32 / 32.0).round_ties_even() as u32 * 32).max(32)
    }

    pub fn get_scale_param(src: &image::RgbImage, target_size: u32) -> Self {
        let src_width = src.width();
        let src_height = src.height();
        let ratio: f32 = if src_width > src_height {
            target_size as f32 / src_width as f32
        } else {
            target_size as f32 / src_height as f32
        };

        let dst_width = Self::nearest_multiple_of_32((src_width as f32 * ratio) as u32);
        let dst_height = Self::nearest_multiple_of_32((src_height as f32 * ratio) as u32);

        let scale_width = dst_width as f32 / src_width as f32;
        let scale_height = dst_height as f32 / src_height as f32;

        Self::new(src_width, src_height, dst_width, dst_height, scale_width, scale_height)
    }
}

impl std::fmt::Display for ScaleParam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "src_width:{},src_height:{},dst_width:{},dst_height:{},scale_width:{},scale_height:{}",
            self.src_width, self.src_height, self.dst_width, self.dst_height, self.scale_width, self.scale_height
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resized_extent(width: u32, height: u32, target_size: u32) -> (u32, u32) {
        let scale = ScaleParam::get_scale_param(&image::RgbImage::new(width, height), target_size);
        (scale.dst_width, scale.dst_height)
    }

    #[test]
    fn should_round_each_side_to_the_nearest_multiple_of_32() {
        assert_eq!(resized_extent(1020, 84, 1020), (1024, 96));
        assert_eq!(resized_extent(1000, 650, 1000), (992, 640));
    }

    #[test]
    fn should_round_halfway_sides_to_the_even_multiple() {
        assert_eq!(resized_extent(144, 80, 144), (128, 64));
        assert_eq!(resized_extent(176, 48, 176), (192, 64));
    }

    #[test]
    fn should_keep_every_side_at_least_32() {
        assert_eq!(resized_extent(640, 10, 640), (640, 32));
    }

    #[test]
    fn should_report_scale_factors_of_the_rounded_extent() {
        let scale = ScaleParam::get_scale_param(&image::RgbImage::new(1020, 84), 1020);
        assert_eq!(scale.scale_width, 1024.0 / 1020.0);
        assert_eq!(scale.scale_height, 96.0 / 84.0);
    }
}
