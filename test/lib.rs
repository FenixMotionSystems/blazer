// test/lib.rs — Funciones de utilidad para pruebas

/// Suma dos enteros
pub fn add(a: i64, b: i64) -> i64 {
    a + b
}

/// Resta dos enteros
pub fn subtract(a: i64, b: i64) -> i64 {
    a - b
}

/// Calcula el factorial iterativo
pub fn factorial(n: u64) -> u64 {
    (1..=n).product()
}

/// Verifica si un número es primo
// TODO: usar criba de Eratóstenes para números grandes
pub fn is_prime(n: u64) -> bool {
    if n < 2 { return false; }
    if n == 2 { return true; }
    if n % 2 == 0 { return false; }
    let mut i = 3;
    while i * i <= n {
        if n % i == 0 { return false; }
        i += 2;
    }
    true
}

/// Invierte un string
pub fn reverse_string(s: &str) -> String {
    s.chars().rev().collect()
}

/// Cuenta palabras en un texto
pub fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_add() {
        assert_eq!(add(2, 3), 5);
        assert_eq!(add(-1, 1), 0);
    }

    #[test]
    fn test_factorial() {
        assert_eq!(factorial(0), 1);
        assert_eq!(factorial(5), 120);
        assert_eq!(factorial(10), 3628800);
    }

    #[test]
    fn test_is_prime() {
        assert!(is_prime(2));
        assert!(is_prime(7));
        assert!(!is_prime(4));
        assert!(!is_prime(1));
    }

    #[test]
    fn test_reverse_string() {
        assert_eq!(reverse_string("hello"), "olleh");
        assert_eq!(reverse_string(""), "");
    }

    #[test]
    fn test_word_count() {
        assert_eq!(word_count("hello world"), 2);
        assert_eq!(word_count(""), 0);
    }
}
