//! A bounded local calculator. No interpreter, variables, filesystem or network.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Calculation {
    expression: String,
}

pub(super) fn calculate(args: &str) -> Result<Value> {
    let request: Calculation = serde_json::from_str(args).map_err(|_| bot::RESPONSE)?;
    Ok(match evaluate(&request.expression) {
        Some(n) if n.fract() == 0.0 => json!(n as i64),
        Some(n) => json!(n),
        None => {
            json!({"error":"Use a short expression with decimal numbers, + - * / and parentheses. No division by zero or out-of-range values."})
        }
    })
}

fn evaluate(text: &str) -> Option<f64> {
    if text.len() > 150 {
        return None;
    }
    let mut rest = text;
    let result = parse(&mut rest, 0, 0)?;
    rest.trim().is_empty().then_some(result)
}

fn parse(rest: &mut &str, minimum: u8, depth: u8) -> Option<f64> {
    if depth > 16 {
        return None;
    }
    *rest = rest.trim_start();
    let mut value = match rest.as_bytes().first()? {
        b'(' => {
            *rest = &rest[1..];
            let inner = parse(rest, 0, depth + 1)?;
            *rest = rest.trim_start().strip_prefix(')')?;
            inner
        }
        sign @ (b'+' | b'-') => {
            let negative = *sign == b'-';
            *rest = &rest[1..];
            let n = parse(rest, 3, depth + 1)?;
            if negative {
                -n
            } else {
                n
            }
        }
        _ => {
            let end = rest
                .find(|c: char| !c.is_ascii_digit() && c != '.')
                .unwrap_or(rest.len());
            let n = rest[..end].parse::<f64>().ok()?;
            *rest = &rest[end..];
            n
        }
    };
    loop {
        if !value.is_finite() || value.abs() >= 1e14 {
            return None;
        }
        *rest = rest.trim_start();
        let op = rest.as_bytes().first().copied();
        let precedence = match op {
            Some(b'+' | b'-') => 1,
            Some(b'*' | b'/') => 2,
            _ => break,
        };
        if precedence < minimum {
            break;
        }
        *rest = &rest[1..];
        let rhs = parse(rest, precedence + 1, depth + 1)?;
        value = match op {
            Some(b'+') => value + rhs,
            Some(b'-') => value - rhs,
            Some(b'*') => value * rhs,
            _ => value / rhs,
        };
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_precedence_associativity_and_numeric_limits() {
        for (expr, result) in [
            ("300+4*600-(900+2*600)", 600.0),
            ("72 / 3 / 4 * 5 * 6", 180.0),
            ("-(1+2)*.5 + +2", 0.5),
            ("1 - 2 - 3", -4.0),
        ] {
            assert_eq!(evaluate(expr), Some(result), "{expr}");
        }
        for bad in [
            "",
            "2 3",
            "1+",
            "1/0",
            "0/0",
            "(1",
            "2)",
            "π",
            "x()",
            "2**3",
            "1e3",
            "NaN",
            "10000000*10000000",
            &"-".repeat(151),
            &format!("{}1", "-".repeat(20)),
        ] {
            assert_eq!(evaluate(bad), None, "{bad}");
        }
        assert!(calculate(r#"{"expression":"2+3","extra":true}"#).is_err());
        assert!(calculate(r#"{"expression":"1/0"}"#).unwrap()["error"].is_string());
    }
}
