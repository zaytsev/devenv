use fd_lock::RwLock;
use miette::{IntoDiagnostic, Result, miette};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

/// Safely write a file with locking, avoiding writing if the content hasn't changed.
///
/// Returns Ok(true) if the file was written, Ok(false) if no write was needed.
///
/// The lock is a blocking advisory lock that another devenv process can hold
/// indefinitely, so the work runs on a blocking thread rather than a tokio worker.
pub async fn write_file_with_lock(path: PathBuf, content: String) -> Result<bool> {
    tokio::task::spawn_blocking(move || {
        // Create parent directories if they don't exist
        if let Some(parent) = path.parent()
            && !parent.exists()
        {
            fs::create_dir_all(parent)
                .into_diagnostic()
                .map_err(|e| miette!("Failed to create directory {}: {}", parent.display(), e))?;
        }

        // Open or create the file with locking
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .into_diagnostic()
            .map_err(|e| miette!("Failed to open file {}: {}", path.display(), e))?;

        // Acquire an exclusive lock on the file
        let mut file_lock = RwLock::new(file);
        let mut file_handle = file_lock
            .write()
            .into_diagnostic()
            .map_err(|e| miette!("Failed to lock file {}: {}", path.display(), e))?;

        // Read existing content from the locked file handle.
        // IMPORTANT: We must read via file_handle (not fs::read_to_string) to avoid a race condition
        // where concurrent processes could read stale content through a separate file handle.
        let mut existing_content = String::new();
        file_handle
            .read_to_string(&mut existing_content)
            .into_diagnostic()
            .map_err(|e| miette!("Failed to read file {}: {}", path.display(), e))?;

        // Compare and write only if different
        if content != existing_content {
            // Seek to beginning before truncating and writing
            file_handle
                .seek(SeekFrom::Start(0))
                .into_diagnostic()
                .map_err(|e| miette!("Failed to seek in file {}: {}", path.display(), e))?;

            file_handle
                .set_len(0)
                .into_diagnostic()
                .map_err(|e| miette!("Failed to truncate file {}: {}", path.display(), e))?;

            file_handle
                .write_all(content.as_bytes())
                .into_diagnostic()
                .map_err(|e| miette!("Failed to write to file {}: {}", path.display(), e))?;

            // File was written
            Ok(true)
        } else {
            // No write needed
            Ok(false)
        }
    })
    .await
    .map_err(|e| miette!("Failed to spawn file write task: {}", e))?
}

/// Expand environment variables in a path string.
///
/// Supports both `$VAR` and `${VAR}` syntax. Unknown variables are replaced
/// with an empty string.
pub fn expand_path(path: &str) -> String {
    let mut result = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if ch == '$' {
            chars.next(); // consume '$'
            let is_braced = chars.peek() == Some(&&'{');
            if is_braced {
                chars.next(); // consume '{'
            }

            let mut var_name = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    var_name.push(c);
                    chars.next();
                } else {
                    break;
                }
            }

            let brace_closed = if is_braced {
                let closed = chars.peek() == Some(&&'}');
                if closed {
                    chars.next(); // consume '}'
                }
                closed
            } else {
                true // unbraced $VAR is always "closed" after the name
            };

            if var_name.is_empty() || !brace_closed {
                // Either `$` followed by non-name char, `${` without `}`,
                // or `${}` with empty name. Emit literal text.
                result.push('$');
                if is_braced {
                    result.push('{');
                }
                result.push_str(&var_name);
                if is_braced && brace_closed {
                    result.push('}');
                }
            } else {
                result.push_str(&std::env::var(&var_name).unwrap_or_default());
            }
        } else {
            result.push(ch);
            chars.next();
        }
    }

    result
}
