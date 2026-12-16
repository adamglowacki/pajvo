use std::path::PathBuf;

fn main() {
    let initial_pdf = std::env::args().nth(1).map(PathBuf::from);
    pajvo::ui::run_app(initial_pdf);
}
