// Seeded from relibc (MIT, vendor/relibc/LICENSE) at 893a3b9133ac, 2026-10-10 (UTC), for milestone 835; nife owns it from here, and its edits say `nife:` where they are (vendor/README.md).
use super::FILE;
use crate::{
    c_str::{CStr, Kind, NulStr, Thin, WStr, Wide},
    header::{
        errno::EILSEQ,
        stdlib::MB_CUR_MAX,
        wchar::{get_char_encoded_length, mbrtowc},
        wctype::WEOF,
    },
    io::Read,
    platform::{
        ERRNO,
        types::{c_char, wchar_t, wint_t},
    },
};
use core::{
    iter::Iterator,
    marker::PhantomData,
    ptr::{self},
};

pub struct BufferReader<'a, T: Kind> {
    buf: NulStr<'a, T>,
}

impl<'a> From<WStr<'a>> for BufferReader<'a, Wide> {
    fn from(buff: WStr<'a>) -> Self {
        BufferReader { buf: buff }
    }
}

impl<'a> From<CStr<'a>> for BufferReader<'a, Thin> {
    fn from(buff: CStr<'a>) -> Self {
        BufferReader { buf: buff }
    }
}

impl<'a, T: Kind> Iterator for BufferReader<'a, T> {
    type Item = Result<T::Char, i32>;

    fn next(&mut self) -> Option<Self::Item> {
        self.buf.split_first().map(|(c, r)| {
            self.buf = r;
            Ok(c)
        })
    }
}

/// nife: reads the stream straight through and gives back what it was asked not to consume, as
/// `ungetc` does, where relibc sought around every character, which a pipe refuses.
pub struct FileReader<'a, T: Kind> {
    f: &'a mut FILE,
    /// The bytes of the last character read, and how many they are.
    last: ([u8; MB_CUR_MAX as usize], usize),
    phantom: PhantomData<T>,
}

impl<'a, T: Kind> FileReader<'a, T> {
    // Gets the wchar at the current position
    #[inline]
    fn get_curret_char(&mut self) -> Result<Option<T::Char>, i32> {
        self.last.1 = 0;
        if T::IS_THIN_NOT_WIDE {
            let mut buf: [u8; 1] = [0];
            match self.f.read(&mut buf) {
                Ok(0) => Ok(None),
                Ok(_) => {
                    self.last.0[0] = buf[0];
                    self.last.1 = 1;
                    Ok(Some(T::Char::from(buf[0])))
                }
                Err(_) => Err(-1),
            }
        } else {
            let buf = &mut [0; MB_CUR_MAX as usize];
            let mut encoded_length = 0;
            let mut bytes_read = 0;

            loop {
                match self.f.read(&mut buf[bytes_read..=bytes_read]) {
                    Ok(0) => return Ok(None),
                    Ok(_) => {}
                    Err(_) => return Err(-1),
                }

                bytes_read += 1;

                if bytes_read == 1 {
                    encoded_length = if let Some(el) = get_char_encoded_length(buf[0]) {
                        el
                    } else {
                        ERRNO.set(EILSEQ);
                        return Self::get_char_from_wint(WEOF).map(Some);
                    };
                }

                if bytes_read >= encoded_length {
                    break;
                }
            }

            let mut wc: wchar_t = 0;
            unsafe {
                mbrtowc(
                    &raw mut wc,
                    buf.as_ptr().cast::<c_char>(),
                    encoded_length,
                    ptr::null_mut(),
                );
            }

            self.last = (*buf, encoded_length);
            Self::get_char_from_wint(wc as wint_t).map(Some)
        }
    }

    /// Gives the last character read back to the stream, to be read next: to the read buffer, which
    /// every reader of a stream reads, unless `ungetc` put it there or the buffer has moved on.
    fn push_back(&mut self) {
        let (bytes, length) = self.last;
        let bytes = &bytes[..length];
        let f = &mut *self.f;
        if f.unget.is_empty() && f.read_buf[..f.read_pos].ends_with(bytes) {
            f.read_pos -= length;
        } else {
            f.unget.extend(bytes.iter().rev());
        }
        self.last.1 = 0;
    }

    fn get_char_from_wint(wc: wint_t) -> Result<T::Char, i32> {
        if let Some(wc_char) = T::chars_from_bytes(&wc.to_be_bytes())
            && wc_char.len() == 1
        {
            Ok(wc_char[0])
        } else {
            Err(-1)
        }
    }
}

impl<'a, T: Kind> Iterator for FileReader<'a, T> {
    type Item = Result<T::Char, i32>;

    fn next(&mut self) -> Option<Self::Item> {
        self.get_curret_char().transpose()
    }
}

impl<'a, T: Kind> From<&'a mut FILE> for FileReader<'a, T> {
    fn from(f: &'a mut FILE) -> Self {
        FileReader {
            f,
            last: ([0; MB_CUR_MAX as usize], 0),
            phantom: PhantomData::<T>,
        }
    }
}

pub enum Reader<'a, T: Kind> {
    FILE(FileReader<'a, T>, PhantomData<T>),
    BUFFER(BufferReader<'a, T>),
}

impl<T: Kind> Reader<'_, T> {
    /// nife: gives back the last character read, so that whoever reads the stream next reads it. A
    /// buffer has no next reader.
    pub fn push_back(&mut self) {
        match self {
            Self::FILE(r, _) => r.push_back(),
            Self::BUFFER(_) => {}
        }
    }
}

impl<'a, T: Kind> Iterator for Reader<'a, T> {
    type Item = Result<T::Char, i32>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::FILE(r, _) => r.next(),
            Self::BUFFER(r) => r.next(),
        }
    }
}

impl<'a, T: Kind> From<&'a mut FILE> for Reader<'a, T> {
    fn from(f: &'a mut FILE) -> Self {
        Self::FILE(f.into(), PhantomData::<T>)
    }
}

impl<'a> From<WStr<'a>> for Reader<'a, Wide> {
    fn from(buff: WStr<'a>) -> Self {
        Self::BUFFER(buff.into())
    }
}

impl<'a> From<CStr<'a>> for Reader<'a, Thin> {
    fn from(buff: CStr<'a>) -> Self {
        Self::BUFFER(buff.into())
    }
}
