//! Ícones desenhados — fase 1 de `docs/UI.md`.
//!
//! Os botões usavam glifos unicode (`⏮ ⏭ ★ ⤺ ⤻`), que dependem da fonte que o
//! host tiver e saem com peso e alinhamento diferentes entre si. Aqui o desenho
//! vem do `Painter`: o mesmo traço em qualquer sistema.
//!
//! ```
//! # use revaanp_ui::icons::{Icon, IconButton};
//! # egui::__run_test_ui(|ui| {
//! if ui.add(IconButton::new(Icon::Proximo)).clicked() {
//!     // próximo preset
//! }
//! # });
//! ```

use crate::style;
use egui::{pos2, Color32, Painter, Pos2, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};

/// Qual ícone desenhar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// Passo anterior (`⏮`).
    Anterior,
    /// Próximo (`⏭`).
    Proximo,
    /// Desfazer (`⤺`).
    Desfazer,
    /// Refazer (`⤻`).
    Refazer,
    /// Favorito: vazado quando falso, cheio em âmbar quando marcado (`★`).
    Favorito,
}

/// Botão de ícone de 24×22, com realce só no hover/seleção (a barra fica plana
/// como hoje). Devolve o mesmo [`Response`] que `ui.button` devolvia.
pub struct IconButton {
    icon: Icon,
    enabled: bool,
    marcado: bool,
    cor: Option<Color32>,
}

impl IconButton {
    pub fn new(icon: Icon) -> Self {
        Self {
            icon,
            enabled: true,
            marcado: false,
            cor: None,
        }
    }

    /// Desabilitado (aguardando um diálogo, por exemplo).
    pub fn enabled(mut self, sim: bool) -> Self {
        self.enabled = sim;
        self
    }

    /// Estado de alternância: fundo de seleção e ícone cheio (favorito).
    pub fn marcado(mut self, sim: bool) -> Self {
        self.marcado = sim;
        self
    }

    /// Cor do traço (sobrepõe a do estado do widget).
    pub fn cor(mut self, cor: Color32) -> Self {
        self.cor = Some(cor);
        self
    }
}

impl egui::Widget for IconButton {
    fn ui(self, ui: &mut Ui) -> Response {
        let sentido = if self.enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(24.0, 22.0), sentido);
        if !ui.is_rect_visible(rect) {
            return resp;
        }
        let vis = ui.style().interact_selectable(&resp, self.marcado);
        let cor = if !self.enabled {
            style::TINTA3
        } else {
            self.cor.unwrap_or(vis.fg_stroke.color)
        };
        let painter = ui.painter();
        if resp.hovered() || resp.is_pointer_button_down_on() || self.marcado {
            painter.rect_filled(rect, vis.corner_radius, vis.weak_bg_fill);
            painter.rect_stroke(rect, vis.corner_radius, vis.bg_stroke, StrokeKind::Inside);
        }
        let centro = rect.center();
        let raio = 7.0;
        match self.icon {
            Icon::Anterior => chevron(painter, centro, raio, cor, true),
            Icon::Proximo => chevron(painter, centro, raio, cor, false),
            Icon::Desfazer => retorno(painter, centro, raio, cor, true),
            Icon::Refazer => retorno(painter, centro, raio, cor, false),
            Icon::Favorito => estrela(painter, centro, raio, cor, self.marcado),
        }
        resp
    }
}

/// Seta de navegação (`<` quando `esquerda`, senão `>`).
fn chevron(p: &Painter, c: Pos2, r: f32, cor: Color32, esquerda: bool) {
    // `s` aponta para onde fica o vértice.
    let s = if esquerda { -1.0 } else { 1.0 };
    p.add(Shape::line(
        vec![
            pos2(c.x - s * r * 0.5, c.y - r * 0.7),
            pos2(c.x + s * r * 0.5, c.y),
            pos2(c.x - s * r * 0.5, c.y + r * 0.7),
        ],
        Stroke::new(1.6_f32, cor),
    ));
}

/// Estrela de 5 pontas: contorno quando vazia, preenchida quando marcada.
fn estrela(p: &Painter, c: Pos2, r: f32, cor: Color32, cheia: bool) {
    let ponto = |i: usize| {
        let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
        let raio = if i.is_multiple_of(2) { r } else { r * 0.45 };
        pos2(c.x + raio * a.cos(), c.y + raio * a.sin())
    };
    if cheia {
        // Fan a partir do centro: a estrela é estrelada em relação ao centro,
        // então cada triângulo (centro, ponto i, ponto i+1) cabe dentro dela.
        let mut pts = vec![c];
        for i in 0..10 {
            pts.push(ponto(i));
        }
        p.add(Shape::convex_polygon(pts, cor, Stroke::NONE));
    } else {
        let mut pts: Vec<Pos2> = (0..10).map(ponto).collect();
        pts.push(pts[0]);
        p.add(Shape::line(pts, Stroke::new(1.3_f32, cor)));
    }
}

/// Seta de retorno: arco por cima com a ponta numa das extremidades.
fn retorno(p: &Painter, c: Pos2, r: f32, cor: Color32, desfazer: bool) {
    let m = if desfazer { 1.0 } else { -1.0 };
    let (ini, fim) = (195.0f32.to_radians(), 345.0f32.to_radians());
    let n = 16;
    let arco: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = ini + (fim - ini) * i as f32 / n as f32;
            pos2(c.x + m * r * 0.85 * a.cos(), c.y + r * 0.85 * a.sin())
        })
        .collect();
    // Ponta na primeira extremidade do arco, apontando para fora dele.
    let ponta = arco[0];
    let dir = (arco[0] - arco[1]).normalized();
    let perp = Vec2::new(-dir.y, dir.x);
    let base = ponta - dir * (r * 0.55);
    p.add(Shape::convex_polygon(
        vec![ponta, base + perp * (r * 0.3), base - perp * (r * 0.3)],
        cor,
        Stroke::NONE,
    ));
    p.add(Shape::line(arco, Stroke::new(1.6_f32, cor)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const TODOS: [Icon; 5] = [
        Icon::Anterior,
        Icon::Proximo,
        Icon::Desfazer,
        Icon::Refazer,
        Icon::Favorito,
    ];

    #[test]
    fn todo_icone_desenha_no_tamanho_padrao() {
        for icon in TODOS {
            let visto = Cell::new(false);
            egui::__run_test_ui(|ui| {
                let resp = ui.add(IconButton::new(icon));
                assert_eq!(resp.rect.size(), Vec2::new(24.0, 22.0));
                visto.set(true);
            });
            assert!(visto.get(), "o ícone {icon:?} não desenhou");
        }
    }

    #[test]
    fn favorito_marcado_desenha_igual_ao_vazio() {
        // O estado só muda a cor/preenchimento, nunca o espaço ocupado: a barra
        // não pode "pular" ao favoritar.
        let marcado = Cell::new(Vec2::ZERO);
        egui::__run_test_ui(|ui| {
            marcado.set(
                ui.add(IconButton::new(Icon::Favorito).marcado(true))
                    .rect
                    .size(),
            );
        });
        let vazio = Cell::new(Vec2::ZERO);
        egui::__run_test_ui(|ui| {
            vazio.set(ui.add(IconButton::new(Icon::Favorito)).rect.size());
        });
        assert_eq!(marcado.get(), vazio.get());
    }

    #[test]
    fn desabilitado_nao_reage_ao_ponteiro() {
        let clique = Cell::new(true);
        egui::__run_test_ui(|ui| {
            clique.set(
                ui.add(IconButton::new(Icon::Anterior).enabled(false))
                    .clicked(),
            );
        });
        assert!(!clique.get());
    }

    /// O vértice do chevron tem que ficar do lado certo (erro fácil de passar:
    /// basta trocar o sinal de um `x`).
    #[test]
    fn chevron_aponta_para_o_lado_certo() {
        let vertices = |icon: Icon| {
            let ctx = egui::Context::default();
            let saida = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(IconButton::new(icon));
                });
            });
            let mut pontos = Vec::new();
            for recortado in &saida.shapes {
                caminhos(&recortado.shape, &mut pontos);
            }
            pontos
                .into_iter()
                .find(|p| p.len() == 3)
                .expect("o chevron é um caminho de 3 pontos")
        };
        let esquerda = vertices(Icon::Anterior);
        assert!(
            esquerda[1].x < esquerda[0].x && esquerda[1].x < esquerda[2].x,
            "Icon::Anterior deveria apontar para a esquerda: {esquerda:?}"
        );
        let direita = vertices(Icon::Proximo);
        assert!(
            direita[1].x > direita[0].x && direita[1].x > direita[2].x,
            "Icon::Proximo deveria apontar para a direita: {direita:?}"
        );
    }

    /// Junta os caminhos (`Shape::Path`) desenhados, inclusive dentro de `Vec`.
    fn caminhos(shape: &Shape, saida: &mut Vec<Vec<Pos2>>) {
        match shape {
            Shape::Path(p) => saida.push(p.points.clone()),
            Shape::Vec(v) => {
                for s in v {
                    caminhos(s, saida);
                }
            }
            _ => {}
        }
    }
}
