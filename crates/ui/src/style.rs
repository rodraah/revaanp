//! Estilo visual do revaanp — fase 0 de `docs/UI.md`.
//!
//! Paleta ("bancada", faceplate escura), tipografia (IBM Plex embutida) e
//! espaçamento. [`install`] é idempotente e barata: as fontes entram uma única
//! vez e o resto do estilo é reaplicado a cada chamada, porque o host pode
//! trocar o estilo do contexto por conta própria (tema do sistema, load do
//! projeto no DAW).

use egui::{Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};
use std::sync::Arc;

// ------------------------------- paleta -------------------------------------

/// Fundo da janela.
pub const CHASSI: Color32 = Color32::from_rgb(0x1E, 0x21, 0x26);
/// Fundo de módulo / botão em repouso.
pub const PLACA: Color32 = Color32::from_rgb(0x26, 0x2B, 0x33);
/// Placa elevada (hover) e corpo de knob.
pub const PLACA_ALTA: Color32 = Color32::from_rgb(0x2E, 0x34, 0x3D);
/// Recessos, tracks e texto inativo.
pub const RASGO: Color32 = Color32::from_rgb(0x15, 0x18, 0x1C);
/// Hairlines e bordas.
pub const FIO: Color32 = Color32::from_rgb(0x33, 0x3A, 0x44);
/// Âmbar: LED aceso, arco de valor, valor em arrasto. O único acento.
pub const SINAL: Color32 = Color32::from_rgb(0xF0, 0xA6, 0x3C);
/// LED apagado.
pub const SINAL_APAGADO: Color32 = Color32::from_rgb(0x4A, 0x3A, 0x22);
/// Texto primário.
pub const TINTA: Color32 = Color32::from_rgb(0xE6, 0xEA, 0xF0);
/// Rótulos.
pub const TINTA2: Color32 = Color32::from_rgb(0x99, 0xA3, 0xB0);
/// Legendas, unidades, desabilitado.
pub const TINTA3: Color32 = Color32::from_rgb(0x66, 0x70, 0x80);
/// Só erro.
pub const ERRO: Color32 = Color32::from_rgb(0xD2, 0x60, 0x4F);
/// Corda afinada (afinador): verde suave, o único verde da paleta.
pub const AFINADO: Color32 = Color32::from_rgb(0x7C, 0xC4, 0x8A);

// ------------------------------ tipografia ----------------------------------

const PLEX: &[u8] = include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf");
const PLEX_FORTE: &[u8] = include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf");
const PLEX_MONO: &[u8] = include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf");

const FONTE_TEXTO: &str = "plex";
const FONTE_FORTE: &str = "plex-forte";
const FONTE_MONO: &str = "plex-mono";
const FAMILIA_FORTE: &str = "plex-semibold";

/// Tamanhos da escala tipográfica (3 passos + título).
pub const TAM_MIUDO: f32 = 10.0;
pub const TAM_GRAFADO: f32 = 11.0;
pub const TAM_CORPO: f32 = 12.0;
pub const TAM_TITULO: f32 = 15.0;

/// Família do texto grafado (silkscreen) e dos títulos, **crua**.
///
/// Apontar para ela antes de o egui carregar as fontes faz o epaint dar panic
/// ("not bound to any fonts"): as fontes pedidas em [`install`] só valem a
/// partir do pass seguinte. Prefira [`fonte_forte`], que cai para a
/// proporcional enquanto isso.
pub fn familia_forte() -> FontFamily {
    FontFamily::Name(FAMILIA_FORTE.into())
}

/// Fonte do texto grafado, no tamanho da escala; segura em qualquer pass.
pub fn fonte_forte(ctx: &Context, tamanho: f32) -> FontId {
    FontId::new(tamanho, familia_forte_ou(ctx))
}

/// Família grafada quando as fontes do app já valem; proporcional antes disso.
pub fn familia_forte_ou(ctx: &Context) -> FontFamily {
    if fontes_carregadas(ctx) {
        familia_forte()
    } else {
        FontFamily::Proportional
    }
}

/// `true` quando as fontes embutidas já foram carregadas pelo egui.
pub fn fontes_carregadas(ctx: &Context) -> bool {
    match ctx.data(|d| d.get_temp::<Option<u64>>(id_fontes())) {
        // As fontes pedidas num pass entram em vigor no começo do seguinte.
        Some(Some(pass_pedido)) => ctx.cumulative_pass_nr() > pass_pedido,
        _ => false,
    }
}

/// Fonte monoespaçada (leituras de valor), no tamanho da escala.
pub fn fonte_mono(tamanho: f32) -> FontId {
    FontId::new(tamanho, FontFamily::Monospace)
}

// ------------------------------- instalação ---------------------------------

/// Instala paleta, tipografia e espaçamento no contexto.
pub fn install(ctx: &Context) {
    let fortes = install_fonts(ctx);
    let mut style = (*ctx.style()).clone();
    style.visuals = visuals();
    style.text_styles = text_styles(fortes);
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 4.0);
    style.spacing.menu_margin = egui::Margin::same(6);
    style.spacing.interact_size = egui::vec2(28.0, 22.0);
    style.spacing.slider_width = 150.0;
    style.spacing.indent = 14.0;
    style.spacing.scroll.bar_width = 8.0;
    ctx.set_style(style);
}

/// Pede as fontes embutidas (uma vez por contexto) e diz se já valem.
fn install_fonts(ctx: &Context) -> bool {
    if ctx
        .data(|d| d.get_temp::<Option<u64>>(id_fontes()))
        .is_none()
    {
        ctx.set_fonts(fontes());
        let pass = ctx.cumulative_pass_nr();
        ctx.data_mut(|d| d.insert_temp(id_fontes(), Some(pass)));
    }
    fontes_carregadas(ctx)
}

/// Definições de fonte do app: Plex na frente, egui como reserva.
fn fontes() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert(FONTE_TEXTO.into(), Arc::new(FontData::from_static(PLEX)));
    fonts.font_data.insert(
        FONTE_FORTE.into(),
        Arc::new(FontData::from_static(PLEX_FORTE)),
    );
    fonts.font_data.insert(
        FONTE_MONO.into(),
        Arc::new(FontData::from_static(PLEX_MONO)),
    );
    // A Plex assume a frente e as fontes do egui continuam como reserva: os
    // glifos que a Plex não tem (ex.: emoji) seguem aparecendo.
    for (familia, fonte) in [
        (FontFamily::Proportional, FONTE_TEXTO),
        (FontFamily::Monospace, FONTE_MONO),
    ] {
        fonts
            .families
            .entry(familia)
            .or_default()
            .insert(0, fonte.into());
    }
    fonts.families.insert(
        FontFamily::Name(FAMILIA_FORTE.into()),
        vec![FONTE_FORTE.into(), FONTE_TEXTO.into()],
    );
    fonts
}

fn id_fontes() -> egui::Id {
    egui::Id::new("revaanp_fontes_instaladas")
}

fn text_styles(fortes: bool) -> std::collections::BTreeMap<TextStyle, FontId> {
    let grafado = if fortes {
        familia_forte()
    } else {
        FontFamily::Proportional
    };
    [
        (
            TextStyle::Small,
            FontId::new(TAM_MIUDO, FontFamily::Proportional),
        ),
        (
            TextStyle::Body,
            FontId::new(TAM_CORPO, FontFamily::Proportional),
        ),
        (
            TextStyle::Button,
            FontId::new(TAM_CORPO, FontFamily::Proportional),
        ),
        (TextStyle::Heading, FontId::new(TAM_TITULO, grafado)),
        (TextStyle::Monospace, fonte_mono(TAM_CORPO)),
    ]
    .into()
}

fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.panel_fill = CHASSI;
    v.window_fill = PLACA;
    v.window_stroke = Stroke::new(1.0_f32, FIO);
    v.window_corner_radius = egui::CornerRadius::same(4);
    v.window_shadow = egui::epaint::Shadow::NONE;
    v.popup_shadow = egui::epaint::Shadow::NONE;
    v.menu_corner_radius = egui::CornerRadius::same(4);
    v.extreme_bg_color = RASGO;
    v.faint_bg_color = PLACA;
    v.code_bg_color = RASGO;
    v.warn_fg_color = SINAL;
    v.error_fg_color = ERRO;
    v.hyperlink_color = SINAL;
    v.slider_trailing_fill = true;
    // Sem realce azul do tema: seleção é âmbar translúcido.
    v.selection.bg_fill = Color32::from_rgba_unmultiplied(0xF0, 0xA6, 0x3C, 44);
    v.selection.stroke = Stroke::new(1.0_f32, SINAL);

    let raio = egui::CornerRadius::same(3);
    let widgets = &mut v.widgets;

    widgets.noninteractive.bg_fill = PLACA;
    widgets.noninteractive.weak_bg_fill = PLACA;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, FIO);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TINTA2);
    widgets.noninteractive.corner_radius = raio;

    widgets.inactive.bg_fill = RASGO;
    widgets.inactive.weak_bg_fill = PLACA;
    widgets.inactive.bg_stroke = Stroke::new(1.0_f32, FIO);
    widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TINTA);
    widgets.inactive.corner_radius = raio;

    widgets.hovered.bg_fill = PLACA_ALTA;
    widgets.hovered.weak_bg_fill = PLACA_ALTA;
    widgets.hovered.bg_stroke = Stroke::new(1.0_f32, SINAL);
    widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TINTA);
    widgets.hovered.corner_radius = raio;
    widgets.hovered.expansion = 0.0;

    widgets.active.bg_fill = PLACA_ALTA;
    widgets.active.weak_bg_fill = PLACA_ALTA;
    widgets.active.bg_stroke = Stroke::new(1.0_f32, SINAL);
    widgets.active.fg_stroke = Stroke::new(1.0_f32, TINTA);
    widgets.active.corner_radius = raio;
    widgets.active.expansion = 0.0;

    widgets.open.bg_fill = PLACA_ALTA;
    widgets.open.weak_bg_fill = PLACA_ALTA;
    widgets.open.bg_stroke = Stroke::new(1.0_f32, SINAL);
    widgets.open.fg_stroke = Stroke::new(1.0_f32, TINTA);
    widgets.open.corner_radius = raio;

    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fontes_plex_na_frente_com_reserva_do_egui() {
        let f = fontes();
        let prop = &f.families[&FontFamily::Proportional];
        assert_eq!(prop[0], FONTE_TEXTO);
        assert_eq!(prop.iter().filter(|n| *n == FONTE_TEXTO).count(), 1);
        assert!(prop.len() > 1, "as fontes do egui continuam como reserva");
        assert_eq!(f.families[&FontFamily::Monospace][0], FONTE_MONO);
        assert_eq!(
            f.families[&FontFamily::Name(FAMILIA_FORTE.into())][0],
            FONTE_FORTE
        );
    }

    #[test]
    fn install_repetido_nao_troca_a_paleta() {
        // O host chama `install` a cada frame; repetir não pode acumular nem
        // desfazer o estilo.
        let ctx = Context::default();
        install(&ctx);
        install(&ctx);
        let s = ctx.style();
        assert_eq!(s.visuals.panel_fill, CHASSI);
        assert_eq!(s.visuals.widgets.hovered.bg_stroke.color, SINAL);
        assert_eq!(s.text_styles[&TextStyle::Heading].size, TAM_TITULO);
    }

    #[test]
    fn paleta_segue_o_brief() {
        // docs/UI.md §4: um único acento, âmbar.
        assert_eq!(SINAL, Color32::from_rgb(0xF0, 0xA6, 0x3C));
        assert_eq!(CHASSI, Color32::from_rgb(0x1E, 0x21, 0x26));
        assert_eq!(FIO, Color32::from_rgb(0x33, 0x3A, 0x44));
    }

    #[test]
    fn plex_carrega_e_mede_os_textos_da_ui() {
        // Fonte quebrada/ausente só apareceria aqui: inclui os acentos e a
        // pontuação que a UI usa (setas e reticências vêm da reserva do egui).
        let ctx = Context::default();
        install(&ctx);
        let mut primeiro = 0.0;
        let mut grafado = 0.0;
        let mut medir = |ctx: &Context| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let largura = |ui: &mut egui::Ui, texto: &str, fonte: FontId| {
                    ui.painter()
                        .layout_no_wrap(texto.to_owned(), fonte, TINTA)
                        .size()
                        .x
                };
                let largura_mono = largura(ui, "Ganho de saída: −16,0 dB…", fonte_mono(TAM_CORPO));
                if primeiro == 0.0 {
                    primeiro = largura_mono;
                } else {
                    grafado = largura(ui, "AMPLIFICADOR", fonte_forte(ctx, TAM_GRAFADO));
                }
            });
        };
        let _ = ctx.run(Default::default(), |ctx| medir(ctx));
        let _ = ctx.run(Default::default(), |ctx| {
            install(ctx);
            medir(ctx);
        });
        assert!(primeiro > 60.0, "leitura mono saiu curta: {primeiro}");
        assert!(grafado > 60.0, "silkscreen saiu curto: {grafado}");
    }

    #[test]
    fn estilo_nunca_aponta_para_familia_ainda_nao_carregada() {
        // Pior caso: o host só chama `install` de dentro de um pass (é o que
        // `show` faz). O estilo do próprio pass não pode apontar para a família
        // Plex-Forte — o epaint daria panic ("not bound to any fonts").
        let ctx = Context::default();
        let mut familia = FontFamily::Proportional;
        let _ = ctx.run(Default::default(), |ctx| {
            install(ctx);
            familia = ctx.style().text_styles[&TextStyle::Heading].family.clone();
        });
        assert_ne!(familia, familia_forte(), "família antes de carregar");
        let _ = ctx.run(Default::default(), |ctx| {
            install(ctx);
            familia = ctx.style().text_styles[&TextStyle::Heading].family.clone();
        });
        assert_eq!(
            familia,
            familia_forte(),
            "com as fontes carregadas o título usa a Plex SemiBold"
        );
    }
}
