use super::*;

impl Output<'_> {
    pub(super) fn intro(&mut self) {
        let o = self.o;
        let b = &mut self.buf;
        if let Some(file) = o.intro { if let Ok(data) = sys::read_file(file) { b.extend(data); } return; }
        b.extend(b"<!DOCTYPE html>\n<html>\n<head>\n <meta http-equiv=\"Content-Type\" content=\"text/html; charset=");
        if o.charset.is_empty() { b.extend(b"iso-8859-1"); } else { b.extend(o.charset); }
        b.extend(b"\">\n <meta name=\"Author\" content=\"Made by 'tree'\">\n <meta name=\"GENERATOR\" content=\"");
        let v = version(o);
        b.extend(&v[..v.len()-1]);
        b.extend(b"\">\n <title>"); b.extend(o.title);
        b.extend(br#"</title>
 <style type="text/css">
  BODY { font-family : monospace, sans-serif;  color: black;}
  P { font-family : monospace, sans-serif; color: black; margin:0px; padding: 0px;}
  A:visited { text-decoration : none; margin : 0px; padding : 0px;}
  A:link    { text-decoration : none; margin : 0px; padding : 0px;}
  A:hover   { text-decoration: underline; background-color : yellow; margin : 0px; padding : 0px;}
  A:active  { margin : 0px; padding : 0px;}
  .VERSION { font-size: small; font-family : arial, sans-serif; }
  .NORM  { color: black;  }
  .FIFO  { color: purple; }
  .CHAR  { color: yellow; }
  .DIR   { color: blue;   }
  .BLOCK { color: yellow; }
  .LINK  { color: aqua;   }
  .SOCK  { color: fuchsia;}
  .EXEC  { color: green;  }
 </style>
</head>
<body>
	<h1>"#);
        b.extend(o.title); b.extend(b"</h1><p>\n");
    }
    pub(super) fn outro(&mut self) {
        let b = &mut self.buf;
        if let Some(file) = self.o.outro { if let Ok(data) = sys::read_file(file) { b.extend(data); } return; }
        let mark = self.lines.copyright;
        b.extend(b"\t<hr>\n\t<p class=\"VERSION\">\n\t\t tree v2.3.1 "); b.extend(mark);
        b.extend(b" 1996 - 2026 by Steve Baker and Thomas Moore <br>\n\t\t HTML output hacked and copyleft "); b.extend(mark);
        b.extend(b" 1998 by Francesc Rocher <br>\n\t\t JSON output hacked and copyleft "); b.extend(mark);
        b.extend(b" 2014 by Florian Sesser <br>\n\t\t Charsets / OS/2 support "); b.extend(mark);
        b.extend(b" 2001 by Kyosuke Tokoro\n\t</p>\n</body>\n</html>\n");
    }
    pub(super) fn html(&mut self, e: &Entry, name: &[u8], parent: &[u8]) {
        let o = self.o;
        let b = &mut self.buf;
        b.extend(b"<a");
        if e.mode != 0 {
            if o.color {
                let class: &[u8] = match e.target & sys::S_IFMT {
                    DIR => b"DIR", sys::S_IFIFO => b"FIFO", 0o020000 => b"CHAR", 0o060000 => b"BLOCK",
                    _ if e.target & 0o111 != 0 => b"EXEC", 0o140000 => b"SOCK", LINK => b"LINK", _ => b"NORM",
                };
                b.extend(b" class=\""); b.extend(class); b.push(b'"');
            }
            if let Some(note) = &e.meta().note {
                b.extend(b" title=\""); markup::escape(b, note, false); b.push(b'"');
            }
            if !o.no_links {
                b.extend(b" href=\""); b.extend(o.href);
                if parent != name {
                    if o.relative && !self.indexed { url(b, parent.get(self.root_len..).unwrap_or(parent)); }
                    else { url(b, parent); }
                    if !parent.ends_with(b"/") { b.push(b'/'); }
                }
                if parent != name || !o.relative { url(b, name); }
                if self.indexed { b.push(b'/'); b.extend(INDEX); }
                else if e.dir() { b.push(b'/'); }
                b.push(b'"');
            }
        }
        b.push(b'>'); markup::escape(b, name, false); b.extend(b"</a>");
    }
}
