/// Resultado de una evaluación aritmética pura.
#[derive(Debug, Clone, PartialEq)]
pub struct CalcResult {
    pub value: f64,
    pub formatted: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    Num(f64),
    Plus,
    Minus,
    Mul,
    Div,
    Pow,
    LParen,
    RParen,
}

fn tokenize(input: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut tokens = Vec::new();
    while i < len {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '+' => {
                tokens.push(Token::Plus);
                i += 1;
            }
            '-' => {
                tokens.push(Token::Minus);
                i += 1;
            }
            '*' => {
                if i + 1 < len && chars[i + 1] == '*' {
                    tokens.push(Token::Pow);
                    i += 2;
                } else {
                    tokens.push(Token::Mul);
                    i += 1;
                }
            }
            '/' => {
                tokens.push(Token::Div);
                i += 1;
            }
            '^' => {
                tokens.push(Token::Pow);
                i += 1;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            '0'..='9' | '.' => {
                let start = i;
                let mut seen_dot = false;
                if c == '.' {
                    seen_dot = true;
                    i += 1;
                    if i >= len || !chars[i].is_ascii_digit() {
                        return None;
                    }
                }
                while i < len && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    if chars[i] == '.' {
                        if seen_dot {
                            return None;
                        }
                        seen_dot = true;
                    }
                    i += 1;
                }
                if chars[i - 1] == '.' {
                    return None;
                }
                let text: String = chars[start..i].iter().collect();
                let value: f64 = text.parse().ok()?;
                tokens.push(Token::Num(value));
            }
            _ => return None,
        }
    }
    Some(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    binary_ops: usize,
}

impl Parser {
    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.pos).copied()
    }

    fn advance(&mut self) -> Option<Token> {
        let tok = self.peek()?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut left = self.parse_term()?;
        loop {
            match self.peek() {
                Some(Token::Plus) => {
                    self.advance();
                    self.binary_ops += 1;
                    let right = self.parse_term()?;
                    left += right;
                }
                Some(Token::Minus) => {
                    self.advance();
                    self.binary_ops += 1;
                    let right = self.parse_term()?;
                    left -= right;
                }
                _ => break,
            }
        }
        Some(left)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut left = self.parse_unary()?;
        loop {
            match self.peek() {
                Some(Token::Mul) => {
                    self.advance();
                    self.binary_ops += 1;
                    let right = self.parse_unary()?;
                    left *= right;
                }
                Some(Token::Div) => {
                    self.advance();
                    self.binary_ops += 1;
                    let right = self.parse_unary()?;
                    if right == 0.0 {
                        return None;
                    }
                    left /= right;
                }
                _ => break,
            }
        }
        Some(left)
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(Token::Plus) => {
                self.advance();
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.advance();
                Some(-self.parse_unary()?)
            }
            _ => self.parse_power(),
        }
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_primary()?;
        if matches!(self.peek(), Some(Token::Pow)) {
            self.advance();
            self.binary_ops += 1;
            let exponent = self.parse_unary()?;
            Some(base.powf(exponent))
        } else {
            Some(base)
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        match self.advance()? {
            Token::Num(v) => Some(v),
            Token::LParen => {
                let value = self.parse_expr()?;
                if self.advance()? != Token::RParen {
                    return None;
                }
                Some(value)
            }
            _ => None,
        }
    }
}

fn format_value(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 {
        return format!("{value:.0}");
    }
    let mut s = format!("{value:.6}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        return "0".to_string();
    }
    s
}

/// Evalúa una expresión aritmética pura (`+ - * / ^ **`, paréntesis, unario).
///
/// Devuelve `None` si la entrada no es una expresión aritmética válida con al
/// menos un operador binario, o si el resultado no es finito.
pub fn evaluate(input: &str) -> Option<CalcResult> {
    let tokens = tokenize(input)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        binary_ops: 0,
    };
    let value = parser.parse_expr()?;
    if parser.pos != parser.tokens.len() || parser.binary_ops == 0 {
        return None;
    }
    if !value.is_finite() {
        return None;
    }
    Some(CalcResult {
        value,
        formatted: format_value(value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(expr: &str, value: f64, formatted: &str) {
        let r = evaluate(expr).expect("expected Some");
        assert!((r.value - value).abs() < 1e-9, "{expr}: got {}", r.value);
        assert_eq!(r.formatted, formatted);
    }

    #[test]
    fn evaluates_simple_addition() {
        check("2+3", 5.0, "5");
    }

    #[test]
    fn evaluates_subtraction_and_negative_result() {
        check("2-3", -1.0, "-1");
    }

    #[test]
    fn respects_multiplication_precedence() {
        check("2+3*4", 14.0, "14");
        check("10-6/2", 7.0, "7");
    }

    #[test]
    fn evaluates_decimals_and_whitespace() {
        check(" 0.1 + 0.2 ", 0.1 + 0.2, "0.3");
        check("1.5*2", 3.0, "3");
    }

    #[test]
    fn respects_parentheses() {
        check("(2+3)*4", 20.0, "20");
        check("2*(3+(4-1))", 12.0, "12");
        check("(2+3)", 5.0, "5");
    }

    #[test]
    fn evaluates_unary_operators() {
        check("-5+8", 3.0, "3");
        check("+7-2", 5.0, "5");
        check("-(2+3)*2", -10.0, "-10");
        check("2*-3", -6.0, "-6");
    }

    #[test]
    fn power_is_right_associative() {
        check("2^10", 1024.0, "1024");
        check("2**3", 8.0, "8");
        check("2^3^2", 512.0, "512");
        check("2^-1", 0.5, "0.5");
    }

    #[test]
    fn formats_fractions_and_integers() {
        check("4/2", 2.0, "2");
        check("1/3", 1.0 / 3.0, "0.333333");
        check("2/3", 2.0 / 3.0, "0.666667");
        check("1/8", 0.125, "0.125");
        check("0-0.0", 0.0, "0");
        check("2+2.5", 4.5, "4.5");
    }

    #[test]
    fn decimal_with_leading_dot_is_valid_operand() {
        check(".5+1", 1.5, "1.5");
    }

    #[test]
    fn rejects_division_by_zero_and_non_finite() {
        assert!(evaluate("1/0").is_none());
        assert!(evaluate("0/0").is_none());
        assert!(evaluate("1/(2-2)").is_none());
        assert!(evaluate("(-8)^0.5").is_none());
        assert!(evaluate("2^100000").is_none());
    }

    #[test]
    fn rejects_invalid_syntax() {
        for bad in [
            "", "   ", "2+", "+2", "*3", "(2+3", "2+3)", "()", "(2+)", "2**", "^2", "2^", "1..2",
            "2.2.2", ".", "1.", "2+*3", "2 3", "2(3+4)",
        ] {
            assert!(evaluate(bad).is_none(), "{bad:?} should be None");
        }
    }

    #[test]
    fn rejects_inputs_without_binary_operator() {
        for bad in ["2025", ".5", "-5", "(2)", "--3"] {
            assert!(evaluate(bad).is_none(), "{bad:?} should be None");
        }
    }

    #[test]
    fn rejects_non_math_text_and_filters() {
        for bad in [
            "pagos luis",
            "ext:pdf",
            "2+dos",
            "dir:",
            "2+2 abc",
            "1,000+2",
            "2+2;",
            "a+b",
            "2+2_0",
        ] {
            assert!(evaluate(bad).is_none(), "{bad:?} should be None");
        }
    }
}
