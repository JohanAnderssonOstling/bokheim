//! EPUB annotation, footnote, and image overlays.

use crate::epub::EpubDocument;
use crate::shell::reader::ReaderView;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, Image, ImageFormat, IntoElement, Window};
use gpui_component::IconName;
use image::RgbaImage;
use skrift_column_paginator::OpenedImage;
use std::sync::Arc;
use ui_components as components;
use ui_text::text;

impl EpubDocument {
    pub(crate) fn open_image(&mut self, uri: &str, image: &OpenedImage, window: &mut Window, cx: &mut App) {
        let save_image = std::mem::take(&mut self.save_opened_image);
        let image = match image {
            OpenedImage::Raster { width, height, rgba } => {
                let Some(buffer) = RgbaImage::from_raw(*width as u32, *height as u32, rgba.clone()) else { return };
                let Ok(image) = Image::from_rgba(&buffer) else { return };
                image
            }
            OpenedImage::Svg { bytes } => Image::from_bytes(ImageFormat::Svg, bytes.clone()),
            OpenedImage::Encoded { bytes } => {
                let extension = uri.rsplit('.').next().unwrap_or_default().split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();
                let format = match extension.as_str() {
                    "jpg" | "jpeg" => ImageFormat::Jpeg,
                    "webp" => ImageFormat::Webp,
                    "gif" => ImageFormat::Gif,
                    "svg" | "svgz" => ImageFormat::Svg,
                    "bmp" => ImageFormat::Bmp,
                    "tif" | "tiff" => ImageFormat::Tiff,
                    "ico" => ImageFormat::Ico,
                    "pnm" | "ppm" | "pgm" | "pbm" => ImageFormat::Pnm,
                    _ => ImageFormat::Png,
                };
                Image::from_bytes(format, bytes.clone())
            }
        };
        if save_image {
            ui_components::save_image(Arc::new(image), window, cx);
            return;
        }
        self.image_backdrop = self.renderer.update(cx, |view, _| view.page_snapshot());
        #[cfg(all(feature = "image-zoom", not(feature = "kobo")))]
        self.image_canvas.update(cx, |canvas, _| canvas.camera = Default::default());
        self.image_preview = Some(Arc::new(image));
    }

    pub(crate) fn render_footnote(&self, cx: &mut Context<ReaderView>) -> Option<AnyElement> {
        let (_, prepared) = self.footnote.clone()?;
        let theme = components::browser_theme(cx);
        let panel = components::reader_footnote_panel(theme).child(components::section_title(text!(reader::footnote))).child(html_view_gpui::HtmlNoteElement::new(self.renderer.clone(), prepared));
        Some(
            panel
                .child(components::action_row().child(components::action_button("reader-footnote-open", text!(reader::go_to_note)).icon(IconName::ArrowRight).on_click(cx.listener(|this, _, _, cx| this.navigate_from_footnote(cx)))).child(
                    components::action_button("reader-footnote-close", text!(common::close)).icon(IconName::Close).on_click(cx.listener(|this, _, _, cx| {
                        this.document.epub_mut().footnote = None;
                        cx.notify();
                    })),
                ))
                .into_any_element(),
        )
    }

    pub(crate) fn render_image_preview(&self, entity: &Entity<ReaderView>, window: &Window) -> Option<AnyElement> {
        let image = self.image_preview.clone()?;
        let close_image = entity.clone();
        let popup = components::ReaderImagePopup::new(image, window.viewport_size());
        #[cfg(all(feature = "image-zoom", not(feature = "kobo")))]
        let popup = popup.with_canvas(self.image_canvas.clone());
        Some(
            popup
                .on_dismiss(move |_, cx| {
                    close_image.update(cx, |this, cx| {
                        this.document.epub_mut().image_preview = None;
                        cx.notify();
                    })
                })
                .into_any_element(),
        )
    }
}
