import McpExec.Model.Path

/-! A Unix filesystem over inodes, and the kernel calls the walk and the write make. -/

namespace McpExec.Model

/-- An inode number. A held handle is one of these. -/
abbrev Ino := Nat

/-- What an inode holds. `special` is a FIFO, socket or device. -/
inductive Node where
  | dir (entries : Name → Option Ino)
  | file
  | symlink (target : Bytes)
  | special

/-- A filesystem. Inodes from `next` on are unused; `rootIno` is `/`. -/
structure Fs where
  nodes : Ino → Option Node
  next : Ino

/-- The inode of `/`. -/
def rootIno : Ino := 0

/-- The inode `name` leads to in directory `d`, without following anything. -/
def Fs.lookup (fs : Fs) (d : Ino) (name : Name) : Option Ino :=
  match fs.nodes d with
  | some (.dir entries) => entries name
  | _ => none

/-- `i` is a directory. -/
def Fs.isDir (fs : Fs) (i : Ino) : Bool :=
  match fs.nodes i with
  | some (.dir _) => true
  | _ => false

/-- The node an entry leads to. -/
def Fs.entry (fs : Fs) (d : Ino) (name : Name) : Option Node :=
  (fs.lookup d name).bind fs.nodes

/-- The directory reached from directory `i` by real directory entries only, following no link.
A path with `chain fs rootIno names = some i` canonicalizes to itself. -/
def Fs.chain (fs : Fs) (i : Ino) : List Name → Option Ino
  | [] => if fs.isDir i then some i else none
  | name :: rest => if fs.isDir i then (fs.lookup i name).bind (fs.chain · rest) else none

/-- `errno`, as far as the code tells errors apart. -/
inductive Errno where
  | noent
  | notdir
  | isdir
  | loop
  | exist
  deriving DecidableEq, Repr

/-- The directory a resolution stands in: `stack` lists name and inode, deepest first. -/
def cursor (stack : List (Name × Ino)) : Ino :=
  match stack with
  | [] => rootIno
  | (_, i) :: _ => i

/-- The components a link splices in: a trailing `/` asks for a directory. -/
def linkComponents (target : Bytes) : List Component :=
  components target ++ (if target.getLast? == some 47 then [.curDir] else [])

/-- Kernel path resolution from the directory on top of `stack`, following every link, at most
`hops` of them. -/
def walkPath (fs : Fs) (hops : Nat) (stack : List (Name × Ino)) (cs : List Component) :
    Except Errno (List (Name × Ino)) :=
  match cs with
  | [] => .ok stack
  | .rootDir :: rest => walkPath fs hops [] rest
  | .curDir :: rest =>
    if fs.isDir (cursor stack) then walkPath fs hops stack rest else .error .notdir
  | .parentDir :: rest =>
    if fs.isDir (cursor stack) then walkPath fs hops stack.tail rest else .error .notdir
  | .normal name :: rest =>
    if fs.isDir (cursor stack) then
      match fs.lookup (cursor stack) name with
      | none => .error .noent
      | some i =>
        match fs.nodes i with
        | none => .error .noent
        | some (.symlink target) =>
          if target.isEmpty then .error .noent
          else
            match hops with
            | 0 => .error .loop
            | h + 1 => walkPath fs h stack (linkComponents target ++ rest)
        | some _ => walkPath fs hops ((name, i) :: stack) rest
    else .error .notdir
termination_by (hops, cs.length)

/-- `canonicalize`: the link-free names and the inode. -/
def canonicalize (fs : Fs) (hops : Nat) (cs : List Component) : Except Errno (List Name × Ino) :=
  (walkPath fs hops [] cs).map fun stack => ((stack.map Prod.fst).reverse, cursor stack)

/-- The components of `dirs.join(raw)`: a `..` in `raw` is the parent, not a name. -/
def joinComponents (dirs : List Name) (raw : Bytes) : List Component :=
  (if isAbsolute raw then [] else dirs.map Component.normal) ++ components raw

/-- `symlink_metadata` of `raw` joined to the directory `dirs`, for a name that is not simple:
intermediate links are followed, and a trailing `/` or `/.` follows the last one and wants a
directory. Joining an empty name leaves such a trailing `/`. -/
def lstatPath (fs : Fs) (hops : Nat) (dirs : List Name) (raw : Bytes) : Except Errno Node :=
  let cs := joinComponents dirs raw
  let trailing :=
    raw.isEmpty || raw.getLast? == some 47 || [46, 47].isPrefixOf raw.reverse
  match trailing, cs.getLast? with
  | false, some (.normal name) =>
    match canonicalize fs hops cs.dropLast with
    | .error e => .error e
    | .ok (_, d) =>
      if fs.isDir d then
        match fs.entry d name with
        | some node => .ok node
        | none => .error .noent
      else .error .notdir
  | _, _ =>
    match canonicalize fs hops cs with
    | .error e => .error e
    | .ok (_, i) =>
      if trailing && !fs.isDir i then .error .notdir
      else
        match fs.nodes i with
        | some node => .ok node
        | none => .error .noent

/-- A directory with one more entry. -/
def addEntry (entries : Name → Option Ino) (name : Name) (i : Ino) : Name → Option Ino :=
  fun n => if n = name then some i else entries n

/-- Replaces one inode. -/
def Fs.set (fs : Fs) (i : Ino) (node : Option Node) : Fs :=
  { fs with nodes := fun j => if j = i then node else fs.nodes j }

/-- Links a new inode holding `node` as `name` in directory `d`. -/
def Fs.create (fs : Fs) (d : Ino) (entries : Name → Option Ino) (name : Name) (node : Node) : Fs :=
  let fresh := fs.next
  let linked := fs.set d (some (.dir (addEntry entries name fresh)))
  { linked.set fresh (some node) with next := fresh + 1 }

/-- `mkdirat` on a held directory: never follows anything, fails in a removed directory. -/
def Fs.mkdirat (fs : Fs) (d : Ino) (name : Name) : Except Errno Ino × Fs :=
  match fs.nodes d with
  | some (.dir entries) =>
    match entries name with
    | some _ => (.error .exist, fs)
    | none => (.ok fs.next, fs.create d entries name (.dir fun _ => none))
  | some _ => (.error .notdir, fs)
  | none => (.error .noent, fs)

end McpExec.Model
