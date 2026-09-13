wit_bindgen::generate!({ world: "command", generate_all });
struct Command;
impl exports::wasi::cli::run::Guest for Command {
    async fn run() -> Result<(), ()> {
        let actual = [
            left::next(),
            left::next(),
            right::next(),
            left::next(),
            right::next(),
        ];
        assert_eq!(actual, [1, 2, 1, 3, 2]);
        println!("M28.6 Rust composition: left=1,2,3 right=1,2");
        Ok(())
    }
}
export!(Command);
