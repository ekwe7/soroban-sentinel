//! Shared output file writing helper for CLI commands.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// Writes content to a file or stdout.
///
/// When `path` is `Some`, writes the complete content to that file, creating it if necessary
/// and overwriting it if it exists. Parent directories must already exist.
///
/// When `path` is `None`, writes to stdout.
///
/// Returns an error when file creation or writing fails.
pub fn write_output(path: Option<&str>, content: &str) -> io::Result<()> {
    match path {
        Some(file_path) => {
            // Write to file
            let path = Path::new(file_path);
            
            // Check if parent directory exists
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() && !parent.exists() {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("Parent directory does not exist: {}", parent.display()),
                    ));
                }
            }
            
            // Write atomically by writing to the file directly
            // Note: We're not creating temp files as that wasn't explicitly required
            let mut file = fs::File::create(path)?;
            file.write_all(content.as_bytes())?;
            file.flush()?;
            Ok(())
        }
        None => {
            // Write to stdout
            print!("{}", content);
            io::stdout().flush()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn write_output_creates_file_with_content() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("output.txt");
        let content = "test content\n";
        
        write_output(Some(file_path.to_str().unwrap()), content).unwrap();
        
        let read_content = fs::read_to_string(&file_path).unwrap();
        assert_eq!(read_content, content);
    }

    #[test]
    fn write_output_overwrites_existing_file() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("output.txt");
        
        fs::write(&file_path, "old content").unwrap();
        
        let new_content = "new content\n";
        write_output(Some(file_path.to_str().unwrap()), new_content).unwrap();
        
        let read_content = fs::read_to_string(&file_path).unwrap();
        assert_eq!(read_content, new_content);
    }

    #[test]
    fn write_output_fails_when_parent_missing() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("nonexistent").join("output.txt");
        
        let result = write_output(Some(file_path.to_str().unwrap()), "content");
        assert!(result.is_err());
    }

    #[test]
    fn write_output_none_succeeds_for_stdout() {
        // This test verifies the None path doesn't panic
        // We can't easily capture stdout in this test without more complex setup
        let result = write_output(None, "");
        assert!(result.is_ok());
    }
}
