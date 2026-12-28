import McpExec.Model.Fs

/-! `HeldDir::open_write` on Unix: `openat` of one name in a held directory with
`O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW`. File content is not modelled. -/

namespace McpExec.Model

/-- Opens `name` for writing in the held directory `d`: the opened inode and the state after. No
path is resolved, and a link at the name is refused. -/
def openWrite (fs : Fs) (d : Ino) (name : EntryName) : Except Errno (Ino × Fs) :=
  match fs.nodes d with
  | some (.dir entries) =>
    match entries name.val with
    | none => .ok (fs.next, fs.create d entries name.val .file)
    | some i =>
      match fs.nodes i with
      | some (.symlink _) => .error .loop
      | some (.dir _) => .error .isdir
      | some _ => .ok (i, fs)
      | none => .error .noent
  | some _ => .error .notdir
  | none => .error .noent

end McpExec.Model
