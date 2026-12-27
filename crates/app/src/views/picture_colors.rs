use std::{future::Future, path::PathBuf};

use gpui::{
    Context, IntoElement, ObjectFit, PathPromptOptions, Pixels, Render, SharedString, Task, Window,
    div, img, prelude::*, px,
};
use monitor_design::{Button, ColorSwatches, Picture, corner};

use super::appearance::{change, section};
use crate::{config::AppConfig, platform};

/// Takes the theme's color from the wallpaper or another picture.
///
/// Only the chosen color is a setting. The picture just offers some, so it stays here.
pub struct PictureColors {
    shown: Option<Shown>,
    /// What is going on, or what went wrong.
    status: Option<SharedString>,
    /// Starting another one cancels it.
    reading: Option<Task<()>>,
}

struct Shown {
    name: SharedString,
    picture: Picture,
}

impl PictureColors {
    const THUMBNAIL_WIDTH: Pixels = px(72.);
    const HEIGHT: Pixels = px(44.);

    pub fn new() -> Self {
        Self {
            shown: None,
            status: None,
            reading: None,
        }
    }

    fn use_wallpaper(&mut self, cx: &mut Context<Self>) {
        let wallpaper = cx.background_spawn(async { platform::wallpaper() });
        self.read(
            async move {
                let missing = "The wallpaper was not found. Choose a picture instead";
                wallpaper.await.map(Some).ok_or(missing.into())
            },
            cx,
        );
    }

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use picture".into()),
        });
        self.read(
            async move {
                match answer.await {
                    Ok(Ok(paths)) => Ok(paths.and_then(|paths| paths.into_iter().next())),
                    Ok(Err(_)) => Err("The file picker could not be opened".into()),
                    // The window is closing.
                    Err(_) => Ok(None),
                }
            },
            cx,
        );
    }

    /// Waits for a path, then takes the colors from that picture and applies the best one. Does
    /// nothing if there is no path, because the user chose none.
    fn read(
        &mut self,
        path: impl Future<Output = Result<Option<PathBuf>, SharedString>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.reading = Some(cx.spawn(async move |this, cx| {
            let result = match path.await {
                Ok(None) => return,
                Ok(Some(path)) => {
                    let Ok(svg) = this.update(cx, |this, cx| {
                        this.status = Some("Reading the picture…".into());
                        cx.notify();
                        cx.svg_renderer()
                    }) else {
                        return;
                    };
                    cx.background_spawn(async move {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        let picture = Picture::read(&path, &svg)
                            .map_err(|error| SharedString::from(error.to_string()))?;
                        Ok(Shown {
                            name: name.into_owned().into(),
                            picture,
                        })
                    })
                    .await
                }
                Err(error) => Err(error),
            };
            // Fails only if the window is already closing.
            let _ = this.update(cx, |this, cx| this.finish(result, cx));
        }));
    }

    fn finish(&mut self, result: Result<Shown, SharedString>, cx: &mut Context<Self>) {
        self.status = match result {
            Ok(shown) => {
                let best = shown.picture.colors.first().copied();
                if let Some(old) = self.shown.replace(shown) {
                    cx.drop_image(old.picture.thumbnail, None);
                }
                match best {
                    Some(color) => {
                        change(cx, |look| look.set_seed(color));
                        None
                    }
                    None => Some("This picture has only grays".into()),
                }
            }
            Err(error) => Some(error),
        };
        cx.notify();
    }
}

impl Render for PictureColors {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let seed = cx.global::<AppConfig>().appearance.seed();
        let name = self.shown.as_ref().map(|shown| shown.name.clone());
        let detail = self
            .status
            .clone()
            .or(name)
            .unwrap_or("Use the colors of your wallpaper or a picture".into());

        section("From a picture", detail, cx).child(
            div()
                .h(Self::HEIGHT)
                .flex()
                .items_center()
                .gap_3()
                .children(self.shown.as_ref().map(|shown| {
                    img(shown.picture.thumbnail.clone())
                        .flex_none()
                        .w(Self::THUMBNAIL_WIDTH)
                        .h(Self::HEIGHT)
                        .object_fit(ObjectFit::Cover)
                        .rounded(corner::S)
                }))
                .children(self.shown.as_ref().map(|shown| {
                    div().debug_selector(|| "picture-colors".into()).child(
                        ColorSwatches::new("picture-colors", shown.picture.colors.iter().copied())
                            .current(seed)
                            .on_change(|color, _, cx| change(cx, |look| look.set_seed(color))),
                    )
                }))
                .child(div().flex_1())
                .child(
                    Button::new("use-wallpaper", "Wallpaper")
                        .tonal()
                        .icon("monitor")
                        .on_click(cx.listener(|this, _, _, cx| this.use_wallpaper(cx))),
                )
                .child(
                    Button::new("choose-picture", "Picture…")
                        .tonal()
                        .icon("folder-open")
                        .on_click(cx.listener(|this, _, _, cx| this.choose_file(cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::{Entity, TestAppContext, rgb};

    use super::*;
    use crate::views::testing::fake_app;

    fn read(
        view: &Entity<PictureColors>,
        path: Result<Option<PathBuf>, SharedString>,
        cx: &mut TestAppContext,
    ) {
        view.update(cx, |view, cx| view.read(async move { path }, cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_picture_sets_the_theme_color(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let view = cx.new(|_| PictureColors::new());
        let folder = tempfile::tempdir().unwrap();
        let svg = |name: &str, color: &str| {
            let path = folder.path().join(name);
            let picture = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9">
                <rect width="9" height="9" fill="{color}"/></svg>"#
            );
            fs::write(&path, picture).unwrap();
            path
        };
        let seed =
            |cx: &mut TestAppContext| cx.update(|cx| cx.global::<AppConfig>().appearance.seed());
        let status = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.status.clone());
        let before = seed(cx);

        read(&view, Ok(None), cx);
        assert_eq!((seed(cx), status(cx)), (before, None), "nothing chosen");

        read(&view, Ok(Some(svg("pink.svg", "#b3386b"))), cx);
        let pink = seed(cx);
        assert_eq!(status(cx), None);
        let difference = (pink.h - gpui::Hsla::from(rgb(0xb3386b)).h).abs();
        assert!(difference < 0.02, "{pink:?}");

        read(&view, Ok(Some(svg("gray.svg", "#808080"))), cx);
        assert_eq!(seed(cx), pink, "grays leave the color alone");
        assert!(status(cx).is_some());

        read(&view, Ok(Some(folder.path().join("missing.png"))), cx);
        assert_eq!(seed(cx), pink);
        assert_eq!(status(cx).unwrap(), "This file cannot be opened");
    }
}
