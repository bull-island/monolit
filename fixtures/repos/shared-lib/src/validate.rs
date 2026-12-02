use std::fmt;

pub const MAX_NAME_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationError {
    Empty,
    TooLong(usize),
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "name is empty"),
            Self::TooLong(len) => write!(f, "name is {len} bytes, limit is {MAX_NAME_LEN}"),
        }
    }
}

pub fn validate_name(name: &str) -> Result<(), ValidationError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::Empty);
    }
    if exceeds_limit(trimmed) {
        return Err(ValidationError::TooLong(trimmed.len()));
    }
    Ok(())
}

fn exceeds_limit(name: &str) -> bool {
    name.len() > MAX_NAME_LEN
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_blank_names() {
        assert_eq!(validate_name("  "), Err(ValidationError::Empty));
    }

    #[test]
    fn accepts_short_names() {
        assert_eq!(validate_name("widget"), Ok(()));
    }
}
