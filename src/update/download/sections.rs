//! Authenticate consecutive prefixes before handing bytes to zstd. Range
//! workers can finish out of order. Only the small current section is in
//! memory, other sections wait in the same anonymous file as ordinary patches.
use super::*;
use patches::{Patch, SEGMENTS};
use std::{io::Cursor, os::unix::fs::FileExt, sync::mpsc};

pub(super) type Outbox = Vec<mpsc::Sender<File>>;
pub(super) type Inbox = Vec<mpsc::Receiver<File>>;

pub(super) fn pipe(streaming: bool) -> (Outbox, Inbox) {
    (0..if streaming { SEGMENTS } else { 1 })
        .map(|_| mpsc::channel())
        .unzip()
}

pub(super) fn boundary(size: u64, i: usize) -> u64 {
    size * i as u64 / SEGMENTS as u64
}

pub(super) fn open<'a>(
    ready: Inbox,
    patch: &'a Patch,
    prefixes: &'a str,
) -> Result<Box<dyn Read + 'a>> {
    if ready.len() == 1 {
        let mut file = ready[0].recv().context("Incomplete update")?;
        verify_file(&mut file, patch.size, &patch.sha256)?;
        return Ok(Box::new(file));
    }
    ensure!(ready.len() == SEGMENTS && patch.size >= SEGMENTS as u64);
    ensure!(
        hex(prefixes, 64 * (SEGMENTS - 1)),
        "Invalid update checkpoints"
    );
    Ok(Box::new(Checked {
        ready: ready.into_iter(),
        data: Some(Cursor::new(Vec::new())),
        sum: Sha256::new(),
        patch,
        prefixes,
    }))
}

struct Checked<'a> {
    ready: std::vec::IntoIter<mpsc::Receiver<File>>,
    data: Option<Cursor<Vec<u8>>>,
    sum: Sha256,
    patch: &'a Patch,
    prefixes: &'a str,
}

impl Read for Checked<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let data = self
            .data
            .as_mut()
            .ok_or_else(|| io::Error::other("Update verification stopped"))?;
        if data.position() as usize != data.get_ref().len() {
            return data.read(buf);
        }
        // Remove the buffer until it is authenticated. Even a caller
        // retrying a failed read must never receive unverified bytes.
        let i = SEGMENTS - self.ready.len();
        let Some(next) = self.ready.next() else {
            return Ok(0);
        };
        let mut part = self.data.take().unwrap().into_inner();
        let file = next
            .recv()
            .map_err(|_| io::Error::other("Incomplete update"))?;
        let start = boundary(self.patch.size, i);
        let end = boundary(self.patch.size, i + 1);
        part.resize((end - start) as usize, 0);
        file.read_exact_at(&mut part, start)?;
        self.sum.update(&part);
        let expected = if i + 1 == SEGMENTS {
            &self.patch.sha256
        } else {
            &self.prefixes[i * 64..(i + 1) * 64]
        };
        if encode(&self.sum.clone().finalize()) != expected {
            return Err(io::Error::other("Update section failed its SHA-256 check"));
        }
        self.data.insert(Cursor::new(part)).read(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(bytes: &[u8]) -> (Patch, String) {
        let patch = Patch {
            from: "a".repeat(40),
            to: "b".repeat(40),
            offset: 750,
            size: bytes.len() as u64,
            sha256: encode(&Sha256::digest(bytes)),
        };
        let prefixes = (1..SEGMENTS)
            .map(|i| encode(&Sha256::digest(&bytes[..boundary(patch.size, i) as usize])))
            .collect();
        (patch, prefixes)
    }

    #[test]
    fn first_bytes_are_usable_before_later_ranges_exist() -> Result<()> {
        let bytes: Vec<_> = (0..=250u8).collect();
        let (patch, checks) = info(&bytes);
        let (send, ready) = pipe(true);
        let file = tempfile::tempfile()?;
        let first = boundary(patch.size, 1) as usize;
        file.write_all_at(&bytes[..first], 0)?;
        send[0].send(file.try_clone()?)?;
        let mut input = open(ready, &patch, &checks)?;
        let mut result = vec![0; first];
        input.read_exact(&mut result)?;
        assert_eq!(result, bytes[..first]);
        assert_eq!(file.metadata()?.len(), first as u64);
        for i in (1..SEGMENTS).rev() {
            let start = boundary(patch.size, i);
            let end = boundary(patch.size, i + 1);
            file.write_all_at(&bytes[start as usize..end as usize], start)?;
            send[i].send(file.try_clone()?)?;
        }
        input.read_to_end(&mut result)?;
        assert_eq!(result, bytes);
        assert_eq!(input.read(&mut [0])?, 0);
        Ok(())
    }

    #[test]
    fn never_release_bytes_of_a_bad_or_missing_section() -> Result<()> {
        let data = (0..255u8).collect::<Vec<_>>();
        let (patch, checks) = info(&data);
        for i in 0..SEGMENTS {
            for missing in [false, true] {
                let file = tempfile::tempfile()?;
                let (send, ready) = pipe(true);
                let mut broken = data.clone();
                let begin = boundary(patch.size, i);
                broken[begin as usize] ^= 1;
                file.write_all_at(&broken, 0)?;
                for (n, tx) in send.into_iter().enumerate() {
                    if !missing || i != n {
                        tx.send(file.try_clone()?)?;
                    }
                }
                let mut input = open(ready, &patch, &checks)?;
                let mut got = Vec::new();
                assert!(input.read_to_end(&mut got).is_err());
                assert_eq!(got, data[..begin as usize]);
                assert!(input.read(&mut [0; 128]).is_err());
            }
        }
        Ok(())
    }
}
