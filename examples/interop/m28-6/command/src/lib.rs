wit_bindgen::generate!({ world: "command", generate_all });
struct Command;
impl exports::wasi::cli::run::Guest for Command {
    async fn run() -> Result<(), ()> {
        let args = wasi::cli::environment::get_arguments();
        assert!(args.iter().any(|arg| arg == "m28-check"));
        println!("M28.6 Rust command: arguments verified");
        Ok(())
    }
}
export!(Command);
