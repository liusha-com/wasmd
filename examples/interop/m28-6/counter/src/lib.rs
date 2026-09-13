wit_bindgen::generate!({ world: "provider" });
struct Counter;
thread_local! { static VALUE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
impl exports::m28::counter::counter::Guest for Counter {
    fn next() -> u32 {
        VALUE.with(|value| {
            let next = value.get() + 1;
            value.set(next);
            next
        })
    }
}
export!(Counter);
