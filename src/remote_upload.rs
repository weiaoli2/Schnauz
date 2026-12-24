//! Upload under temporary names, then publish with standard SFTP v3
//! RENAME. OpenSSH's interactive "rename" may use POSIX overwrite semantics.
use super::*;
use remote_links::{packet, read_packet};
use std::io::{self, Read, Write};

pub(super) fn upload(
    server: &SftpServer,
    dir: &Path,
    locals: Vec<PathBuf>,
    system: bool,
    progress: &Arc<JobProgress>,
) -> Result<String, String> {
    let server = ssh_connection::for_reconnect(server, system);
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let stage = dir.join(format!(".schnauz-upload-{}-{nonce}", std::process::id()));
    let quoted = sftp_path_arg(stage.to_str().ok_or("Unsupported remote path")?)?;
    let mut commands = vec![format!("mkdir {quoted}")];
    let mut names = Vec::new();
    for local in locals {
        let name = local
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid source filename")?;
        let source = sftp_path_arg(local.to_str().ok_or("Unsupported local path")?)?;
        let temp = stage.join(names.len().to_string());
        let target = sftp_path_arg(temp.to_str().ok_or("Unsupported remote path")?)?;
        commands.push(format!(
            "put {}{source} {target}",
            if local.is_dir() { "-R " } else { "" }
        ));
        names.push(name.to_owned());
    }
    let failure = |e: String| {
        format!(
            "Upload stopped: {e} · Check {} for unfinished items",
            stage.display()
        )
    };
    transfer_status::sftp(&server, &commands.join("\n"), system, progress).map_err(failure)?;
    let mut command = Command::new("/usr/bin/ssh");
    command.args([
        "-T",
        "-o",
        "RemoteCommand=none",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "PermitLocalCommand=no",
    ]);
    command.args(ssh_options(&server, system));
    if server.port != 0 {
        command.arg("-p").arg(server.port.to_string());
    }
    command
        .arg("-s")
        .arg(server.connection_target())
        .arg("sftp");
    let staging = stage.clone();
    let result = workers::command_exchange(
        command,
        Duration::from_secs(60 + names.len() as u64),
        progress.cancel.clone(),
        Box::new(move |stdin, stdout| {
            publish(stdin, stdout, &staging, &names).map(String::into_bytes)
        }),
    )
    .map_err(failure)?;
    if !result.status.success() {
        return Err(failure(ssh_connection::error_message(
            &String::from_utf8_lossy(&result.stderr),
        )));
    }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

fn publish(
    mut writer: impl Write,
    mut reader: impl Read,
    stage: &Path,
    names: &[String],
) -> io::Result<String> {
    let mut init = Vec::new();
    packet(&mut init, &[1, 0, 0, 0, 3]);
    writer.write_all(&init)?;
    if read_packet(&mut reader)?.get(4..9) != Some(&[2, 0, 0, 0, 3][..]) {
        return Err(io::Error::other("SFTP v3 required"));
    }
    let mut id = 0u32;
    let mut request = |kind: u8, paths: &[&Path]| -> io::Result<u32> {
        id += 1;
        let mut data = vec![kind];
        data.extend(id.to_be_bytes());
        for path in paths {
            let bytes = path.as_os_str().as_encoded_bytes();
            data.extend((bytes.len() as u32).to_be_bytes());
            data.extend(bytes);
        }
        let mut buf = Vec::new();
        packet(&mut buf, &data);
        writer.write_all(&buf)?;
        let reply = read_packet(&mut reader)?;
        if reply.get(5..9) == Some(&id.to_be_bytes()[..]) {
            match reply[4] {
                105 if kind == 7 => return Ok(0), // ATTRS, including dangling links
                101 if reply.len() >= 13 => {
                    return Ok(u32::from_be_bytes(reply[9..13].try_into().unwrap()))
                }
                _ => {}
            }
        }
        Err(io::Error::other("Invalid SFTP response"))
    };
    let dir = stage
        .parent()
        .ok_or_else(|| io::Error::other("Invalid upload folder"))?;
    let mut renamed = 0;
    let mut saved = String::new();
    for (i, name) in names.iter().enumerate() {
        let src = stage.join(i.to_string());
        let mut n = 1;
        loop {
            saved = if n == 1 {
                name.clone()
            } else {
                numbered_copy_name(name, n)
            };
            let dest = dir.join(&saved);
            match request(7, &[&dest])? {
                // LSTAT
                0 => {}
                2 => {
                    // NO_SUCH_FILE
                    let status = request(18, &[&src, &dest])?;
                    if status == 0 {
                        if n > 1 {
                            renamed += 1;
                        }
                        break;
                    }
                    // Another writer may have won the race. Only retry collisions.
                    if request(7, &[&dest])? != 0 {
                        return Err(io::Error::other(format!(
                            "Cannot save {saved} (SFTP status {status})"
                        )));
                    }
                }
                status => {
                    return Err(io::Error::other(format!(
                        "Cannot check {saved} (SFTP status {status})"
                    )))
                }
            }
            n += 1;
        }
    }
    if request(15, &[stage])? != 0 {
        return Err(io::Error::other(
            "Files saved, but temporary folder could not be removed",
        ));
    }
    Ok(match (names.len(), renamed) {
        (1, 1) => format!("Kept both · Saved as {saved}"),
        (1, _) => format!("Uploaded {saved}"),
        (count, 0) => format!("Uploaded {count} items"),
        (count, _) => format!("Uploaded {count} items · Renamed {renamed} to keep both copies"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replies(statuses: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        packet(&mut bytes, &[2, 0, 0, 0, 3]);
        for (index, status) in statuses.iter().enumerate() {
            let mut payload = vec![if *status == 105 { 105 } else { 101 }];
            payload.extend(((index + 1) as u32).to_be_bytes());
            payload.extend(if *status == 105 { 0 } else { *status }.to_be_bytes());
            packet(&mut bytes, &payload);
        }
        bytes
    }

    #[test]
    fn keeps_existing_names_and_retries_raced_rename() {
        let responses = replies(&[105, 2, 4, 105, 2, 0, 0]);
        let mut sent = Vec::new();
        let notice = publish(
            &mut sent,
            responses.as_slice(),
            Path::new("/dest/.stage"),
            &["文档.txt".into()],
        )
        .unwrap();
        assert_eq!(notice, "Kept both · Saved as 文档 3.txt");
        let mut input = sent.as_slice();
        let mut renamed = Vec::new();
        while !input.is_empty() {
            let request = read_packet(&mut input).unwrap();
            if request[4] == 18 {
                renamed.push(request);
            }
        }
        assert_eq!(renamed.len(), 2);
        assert!(renamed[0].ends_with("/dest/文档 2.txt".as_bytes()));
        assert!(renamed[1].ends_with("/dest/文档 3.txt".as_bytes()));
    }

    #[test]
    fn permission_errors_do_not_become_collisions() {
        let responses = replies(&[3]);
        let err = publish(
            Vec::new(),
            responses.as_slice(),
            Path::new("/dest/.stage"),
            &[".env".into()],
        )
        .unwrap_err();
        assert!(err.to_string().contains("Cannot check .env"));
        assert_eq!(numbered_copy_name(".env", 2), ".env 2");
    }
}
