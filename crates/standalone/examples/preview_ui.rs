//! Preview TEMPORÁRIO (não versionar): abre a UI do revaanp direto no eframe,
//! pulando a tela de config, e fecha sozinho — serve para inspeção visual
//! durante o redesign (fases de `docs/UI.md`).
use revaanp_ui::Rig;
use std::time::{Duration, Instant};

struct Preview {
    rig: Rig,
    nasceu: Instant,
}

impl eframe::App for Preview {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.nasceu.elapsed() > Duration::from_secs(8) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        revaanp_ui::show(ctx, &mut self.rig);
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

fn main() {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1120.0, 780.0]),
        ..Default::default()
    };
    let fim = eframe::run_native(
        "Revaanp preview",
        options,
        Box::new(|cc| {
            revaanp_ui::style::install(&cc.egui_ctx);
            Ok(Box::new(Preview {
                // `empty_for_tests` (e não `Rig::new`): o preview não pode
                // tocar no diretório de presets/config do usuário.
                rig: Rig::empty_for_tests(),
                nasceu: Instant::now(),
            }) as Box<dyn eframe::App>)
        }),
    );
    println!("preview: fim {fim:?}");
}
