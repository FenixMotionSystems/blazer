// test/main.rs — Archivo de prueba para Codex
// Úsalo con: "lee test/main.rs"  o  "edita test/main.rs"

use std::env;

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() > 1 {
        match args[1].as_str() {
            "greet"   => greet(&args.get(2).map(|s| s.as_str()).unwrap_or("World")),
            "add"     => {
                let a: i64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
                let b: i64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
                println!("{} + {} = {}", a, b, a + b);
            }
            "fib"     => {
                let n: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(10);
                println!("fib({}) = {}", n, fibonacci(n));
            }
            _         => eprintln!("Comando desconocido: {}", args[1]),
        }
    } else {
        println!("Uso: main <greet|add|fib> [args...]");
    }
}

fn greet(name: &str) {
    println!("¡Hola, {}!", name);
}

// TODO: optimizar con memoización
fn fibonacci(n: u32) -> u64 {
    match n {
        0 => 0,
        1 => 1,
        _ => fibonacci(n - 1) + fibonacci(n - 2),
    }
}
