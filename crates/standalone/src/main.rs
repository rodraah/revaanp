//! Revaanp standalone: rig de guitarra (amX + IR + efeitos) com áudio ao vivo.
//!
//! Uso:
//! - `revaanp` abre a tela de config de áudio e depois o rig;
//! - `revaanp --list-devices` lista hosts/dispositivos/taxas e sai;
//! - `revaanp --smoke-test [ms]` conecta o padrão, toca o tom de teste e
//!   relata contadores (diagnóstico sem janela).

mod app;
mod audio;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut smoke = None;
    for a in args.by_ref() {
        if a == "--list-devices" {
            audio::print_device_list();
            return;
        } else if a == "--smoke-test" {
            smoke = Some(2000);
        } else if smoke.is_some() {
            smoke = Some(a.parse().unwrap_or(2000));
        }
    }
    if let Some(ms) = smoke {
        std::process::exit(audio::smoke_test(ms));
    }
    app::run();
}
