fn is_letter(b: u8) -> bool { (b >= 97 && b <= 122) || (b >= 65 && b <= 90) || b == 95 }
fn is_digit(b: u8) -> bool { b >= 48 && b <= 57 }
fn count(text: &[u8]) -> i64 {
    let (mut at, mut tokens, mut hash) = (0usize, 0i64, 0i64);
    while at < text.len() {
        let b = text[at];
        if is_letter(b) {
            while at < text.len() && (is_letter(text[at]) || is_digit(text[at])) {
                hash = (hash * 31 + text[at] as i64) % 1000003; at += 1;
            }
            tokens += 1;
        } else if is_digit(b) {
            while at < text.len() && is_digit(text[at]) { at += 1; }
            tokens += 1;
        } else { if b != 32 && b != 10 { tokens += 1; } at += 1; }
    }
    tokens * 1000003 + hash
}
fn main() {
    let text = "fn add(first: Int, second: Int) -> Int ( first + second * 42 )\n".repeat(20000).into_bytes();
    let mut sum = 0;
    for _ in 0..20 { sum += count(std::hint::black_box(&text)) % 1000; }
    println!("{sum}");
}
