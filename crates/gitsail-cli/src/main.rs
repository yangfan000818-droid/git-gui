mod cli;
mod ops;
mod settings;
mod ui;

use cli::{help_text, parse_args, version_text, Command};
use std::io::IsTerminal;

fn main() {
    let command = match parse_args(std::env::args().skip(1)) {
        Ok(cmd) => cmd,
        Err(msg) => {
            ui::err(&msg);
            std::process::exit(ops::EXIT_ERR);
        }
    };

    match command {
        Command::Help(sub) => {
            println!("{}", help_text(sub.as_deref()));
            return;
        }
        Command::Version => {
            println!("{}", version_text());
            return;
        }
        _ => {}
    }

    // 交互终端允许 git / ssh 按需提示凭据;非交互环境保持禁用以快速失败。
    if std::io::stdin().is_terminal() {
        gitcore::set_terminal_mode(true);
    }

    let settings = settings::load_settings();
    let code = match command {
        Command::Update(ref args) => ops::run_update(args, settings),
        Command::UpdateAll(ref args) => ops::run_update_all(args, settings),
        Command::Push(ref args) => ops::run_push(args, settings),
        Command::PushAll(ref args) => ops::run_push_all(args, settings),
        Command::Continue(ref args) => ops::run_continue(args),
        Command::Abort(ref args) => ops::run_abort(args),
        Command::Help(_) | Command::Version => unreachable!(),
    };

    std::process::exit(code);
}
