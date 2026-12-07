// Transfer, crash and resume of one xfer job over two files, checked with
//   quint typecheck specs/transfer_resume.qnt
//   quint run --max-samples=2000 --max-steps=80 --invariant=safetyInv specs/transfer_resume.qnt
//
// Sources in the code: JobState::on and ItemState::on (model.rs), Engine::open (a job left Running or Waiting restarts
// Queued), worker::attempt, worker::file, worker::large, worker::resolve_taken, copy::open_part and
// copy::copy_large_data (resume at the journal's watermark, trim the part file to it), copy::place_part
// (CreateNew never replaces, Replace only after an Overwrite decision) and worker::complete.
module transfer_resume {
  type JobSt = JQueued | JRunning | JPaused | JWaiting | JCrashed | JDone | JCancelled
  type ItemSt = IPending | ICopying | IConflict | IVerifying | IDone | ISkipped
  type Kind = KCopy | KMove
  type Policy = PAsk | POverwrite | PSkip | PKeepBoth
  type Pre = PreNone | PreDifferent | PreIdentical
  type Dst = NoFile | UserFile | CopiedFile
  type Dec = NoDec | DOverwrite | DSkip | DKeepBoth
  type DecBy = ByNone | ByPolicy | ByUser

  type Item = {
    st: ItemSt,
    pre: Pre,
    wm: int,
    plen: int,
    good: int,
    pos: int,
    dst: Dst,
    sib: bool,
    placed: bool,
    dstGood: bool,
    dec: Dec,
    decBy: DecBy,
    srcOk: bool,
    active: bool,
    seen: bool,
    seenDst: Dst,
    seenSib: bool
  }

  val ITEMS = Set(0, 1)
  val SIZE = 3

  var job: JobSt
  var kind: Kind
  var policy: Policy
  var items: int -> Item

  pure def min2(a: int, b: int): int = if (a < b) a else b
  pure def max2(a: int, b: int): int = if (a > b) a else b

  pure def isTerminal(s: ItemSt): bool = s == IDone or s == ISkipped

  pure def terminal(r: Item, s: ItemSt): Item =
    { ...r, st: s, active: false, pos: 0, seen: true, seenDst: r.dst, seenSib: r.sib }

  pure def startCopy(r: Item): Item =
    if (r.plen >= r.wm)
      { ...r, st: ICopying, active: true, plen: r.wm, good: min2(r.good, r.wm), pos: r.wm }
    else
      { ...r, st: ICopying, active: true, plen: 0, good: 0, pos: 0, wm: 0 }

  pure def endPass(r: Item): Item = { ...r, active: false, pos: 0 }

  pure def damage(r: Item, how: int, cut: int): Item =
    if (not(r.active) or r.placed or how == 0)
      endPass(r)
    else if (how == 1)
      { ...endPass(r), plen: min2(cut, r.plen), good: min2(r.good, min2(cut, r.plen)) }
    else
      { ...endPass(r), plen: r.plen + 1 }

  action init = {
    nondet k = Set(KCopy, KMove).oneOf()
    nondet p = Set(PAsk, POverwrite, PSkip, PKeepBoth).oneOf()
    nondet pre0 = Set(PreNone, PreDifferent, PreIdentical).oneOf()
    nondet pre1 = Set(PreNone, PreDifferent, PreIdentical).oneOf()
    all {
      job' = JQueued,
      kind' = k,
      policy' = p,
      items' = ITEMS.mapBy(i => {
        val pre = if (i == 0) pre0 else pre1
        {
          st: IPending,
          pre: pre,
          wm: 0,
          plen: 0,
          good: 0,
          pos: 0,
          dst: if (pre == PreNone) NoFile else UserFile,
          sib: false,
          placed: false,
          dstGood: false,
          dec: NoDec,
          decBy: ByNone,
          srcOk: true,
          active: false,
          seen: false,
          seenDst: NoFile,
          seenSib: false
        }
      })
    }
  }

  action setJob(target: JobSt): bool = all {
    job' = target,
    kind' = kind,
    policy' = policy,
    items' = items.keys().mapBy(i => endPass(items.get(i)))
  }

  action schedule = all {
    job == JQueued,
    job' = JRunning,
    kind' = kind,
    policy' = policy,
    items' = items
  }

  action pause = all {
    job == JQueued or job == JRunning or job == JWaiting,
    setJob(JPaused)
  }

  action resume = all {
    job == JPaused,
    job' = JQueued,
    kind' = kind,
    policy' = policy,
    items' = items
  }

  action disconnect = all {
    job == JRunning,
    setJob(JWaiting)
  }

  action reconnect = all {
    job == JWaiting,
    job' = JRunning,
    kind' = kind,
    policy' = policy,
    items' = items
  }

  action cancel = all {
    job == JQueued or job == JRunning or job == JPaused or job == JWaiting,
    setJob(JCancelled)
  }

  action crash = {
    nondet how0 = Set(0, 1, 2).oneOf()
    nondet how1 = Set(0, 1, 2).oneOf()
    nondet cut0 = 0.to(SIZE).oneOf()
    nondet cut1 = 0.to(SIZE).oneOf()
    all {
      job == JRunning,
      job' = JCrashed,
      kind' = kind,
      policy' = policy,
      items' = items.keys().mapBy(i =>
        if (i == 0) damage(items.get(0), how0, cut0) else damage(items.get(1), how1, cut1))
    }
  }

  action restart = all {
    job == JCrashed,
    job' = JQueued,
    kind' = kind,
    policy' = policy,
    items' = items
  }

  action finish = all {
    job == JRunning,
    items.keys().forall(i => isTerminal(items.get(i).st)),
    setJob(JDone)
  }

  action stutter = all {
    job == JDone or job == JCancelled,
    job' = job,
    kind' = kind,
    policy' = policy,
    items' = items
  }

  action update(i: int, r: Item): bool = all {
    job == JRunning,
    job' = job,
    kind' = kind,
    policy' = policy,
    items' = items.set(i, r)
  }

  action beginPlaced(i: int): bool = {
    val r = items.get(i)
    all {
      r.placed,
      not(r.active),
      not(isTerminal(r.st)),
      update(i, { ...r, active: true })
    }
  }

  action beginSkipIdentical(i: int): bool = {
    val r = items.get(i)
    all {
      not(r.placed),
      r.st == IPending,
      r.pre == PreIdentical,
      update(i, terminal(r, ISkipped))
    }
  }

  action beginConflict(i: int): bool = {
    val r = items.get(i)
    all {
      not(r.placed),
      r.st == IPending or r.st == ICopying or r.st == IVerifying,
      not(r.active),
      not(r.pre == PreIdentical and r.st == IPending),
      r.dst == UserFile,
      r.dec == NoDec,
      policy == PAsk,
      update(i, { ...r, st: IConflict })
    }
  }

  action beginPolicy(i: int): bool = {
    val r = items.get(i)
    all {
      not(r.placed),
      r.st == IPending or r.st == ICopying or r.st == IVerifying,
      not(r.active),
      not(r.pre == PreIdentical and r.st == IPending),
      r.dst == UserFile,
      r.dec == NoDec,
      policy != PAsk,
      if (policy == PSkip)
        update(i, terminal({ ...r, dec: DSkip, decBy: ByPolicy }, ISkipped))
      else if (policy == POverwrite)
        update(i, startCopy({ ...r, dec: DOverwrite, decBy: ByPolicy }))
      else
        update(i, startCopy({ ...r, dec: DKeepBoth, decBy: ByPolicy }))
    }
  }

  action beginCopy(i: int): bool = {
    val r = items.get(i)
    all {
      not(r.placed),
      r.st == IPending or r.st == ICopying or r.st == IVerifying,
      not(r.active),
      not(r.pre == PreIdentical and r.st == IPending),
      r.dst == NoFile or r.dec == DOverwrite or r.dec == DKeepBoth,
      update(i, startCopy(r))
    }
  }

  action writeChunk(i: int): bool = {
    val r = items.get(i)
    all {
      r.active,
      not(r.placed),
      r.st == ICopying,
      r.pos < SIZE,
      update(i, {
        ...r,
        pos: r.pos + 1,
        plen: max2(r.plen, r.pos + 1),
        good: if (r.good >= r.pos) r.pos + 1 else r.good
      })
    }
  }

  action checkpoint(i: int): bool = {
    val r = items.get(i)
    all {
      r.active,
      not(r.placed),
      r.st == ICopying,
      r.wm < r.pos,
      update(i, { ...r, wm: r.pos })
    }
  }

  action verify(i: int): bool = {
    val r = items.get(i)
    all {
      r.active,
      not(r.placed),
      r.st == ICopying,
      r.pos == SIZE,
      update(i, { ...r, st: IVerifying, wm: SIZE })
    }
  }

  action mismatch(i: int): bool = {
    val r = items.get(i)
    all {
      kind == KMove,
      r.active,
      not(r.placed),
      r.st == IVerifying,
      not(r.good == SIZE and r.plen == SIZE),
      update(i, { ...r, st: ICopying, plen: 0, good: 0, pos: 0 })
    }
  }

  action place(i: int): bool = {
    val r = items.get(i)
    val intact = r.good == SIZE and r.plen == SIZE
    val moved = { ...r, placed: true, dstGood: intact, plen: 0, good: 0, pos: 0 }
    all {
      r.active,
      r.st == IVerifying,
      not(r.placed),
      kind == KCopy or intact,
      any {
        all {
          r.dst == NoFile,
          update(i, { ...moved, dst: CopiedFile })
        },
        all {
          r.dst == UserFile,
          r.dec == DOverwrite,
          update(i, { ...moved, dst: CopiedFile })
        },
        all {
          r.dst == UserFile,
          r.dec == DKeepBoth,
          update(i, { ...moved, sib: true })
        }
      }
    }
  }

  action deleteSource(i: int): bool = {
    val r = items.get(i)
    all {
      kind == KMove,
      r.active,
      r.placed,
      r.srcOk,
      update(i, { ...r, srcOk: false })
    }
  }

  action commit(i: int): bool = {
    val r = items.get(i)
    all {
      r.active,
      r.placed,
      r.st == ICopying or r.st == IVerifying,
      kind == KCopy or not(r.srcOk),
      update(i, terminal(r, IDone))
    }
  }

  action resolve = {
    nondet i = ITEMS.oneOf()
    nondet d = Set(DOverwrite, DSkip, DKeepBoth).oneOf()
    val r = items.get(i)
    all {
      r.st == IConflict,
      job != JDone and job != JCancelled,
      job' = job,
      kind' = kind,
      policy' = policy,
      items' = items.set(i,
        if (d == DSkip)
          terminal({ ...r, dec: DSkip, decBy: ByUser }, ISkipped)
        else
          { ...r, st: ICopying, dec: d, decBy: ByUser })
    }
  }

  action itemStep = {
    nondet i = ITEMS.oneOf()
    any {
      beginPlaced(i),
      beginSkipIdentical(i),
      beginConflict(i),
      beginPolicy(i),
      beginCopy(i),
      writeChunk(i),
      checkpoint(i),
      verify(i),
      mismatch(i),
      place(i),
      deleteSource(i),
      commit(i)
    }
  }

  action faultStep = any {
    pause,
    disconnect,
    cancel,
    crash
  }

  action recoverStep = any {
    resume,
    reconnect,
    restart
  }

  // Random runs pick uniformly among the enabled branches, so item progress is listed several times to keep
  // pause, cancel and crash from ending most runs before a file is copied.
  action step = any {
    itemStep,
    itemStep,
    itemStep,
    itemStep,
    itemStep,
    itemStep,
    itemStep,
    itemStep,
    itemStep,
    itemStep,
    itemStep,
    itemStep,
    schedule,
    finish,
    resolve,
    resolve,
    recoverStep,
    recoverStep,
    faultStep,
    stutter
  }

  pure def copyIsGood(r: Item): bool = r.placed and r.dstGood

  val noSilentDataLoss = ITEMS.forall(i => {
    val r = items.get(i)
    val userDataKept = r.pre == PreNone or r.dst == UserFile or (r.dec == DOverwrite and r.dst == CopiedFile)
    val sourceOrCopy = r.srcOk or copyIsGood(r)
    userDataKept and sourceOrCopy
  })

  val noUnpromptedOverwrite = ITEMS.forall(i => {
    val r = items.get(i)
    (r.pre != PreNone and r.dst == CopiedFile)
      implies (r.dec == DOverwrite and (policy == POverwrite or r.decBy == ByUser))
  })

  val idempotentResume = ITEMS.forall(i => {
    val r = items.get(i)
    r.seen implies (isTerminal(r.st) and r.dst == r.seenDst and r.sib == r.seenSib and not(r.active))
  })

  val completedMatchesSource = (job == JDone) implies ITEMS.forall(i => {
    val r = items.get(i)
    val copied = r.st == IDone and copyIsGood(r) and (r.dst == CopiedFile or (r.dec == DKeepBoth and r.sib))
    val skipped = r.st == ISkipped and (r.dec == DSkip or r.pre == PreIdentical)
    val moved = kind == KCopy or r.st == ISkipped or not(r.srcOk)
    (copied or skipped) and moved
  })

  val watermarkDurable = ITEMS.forall(i => {
    val r = items.get(i)
    r.wm <= r.good or r.plen < r.wm
  })

  val boundsInv = ITEMS.forall(i => {
    val r = items.get(i)
    r.pos <= SIZE and r.plen <= SIZE + 1 and r.good <= r.plen + r.pos
  })

  val safetyInv = noSilentDataLoss and noUnpromptedOverwrite and idempotentResume
    and completedMatchesSource and watermarkDurable and boundsInv

  val neverCompletes = job != JDone

  val witnessOverwrite = not(ITEMS.exists(i => items.get(i).pre != PreNone and items.get(i).dst == CopiedFile))
  val witnessKeepBoth = not(ITEMS.exists(i => items.get(i).sib))
  val witnessUserDecision = not(ITEMS.exists(i => items.get(i).decBy == ByUser and items.get(i).placed))
  val witnessMoveDone = not(job == JDone and kind == KMove)
  val witnessSkipped = not(job == JDone and ITEMS.exists(i => items.get(i).st == ISkipped and items.get(i).pre == PreDifferent))
  val witnessResumeFromWatermark = not(ITEMS.exists(i => items.get(i).active and items.get(i).wm > 0 and items.get(i).pos >= items.get(i).wm and items.get(i).st == ICopying and items.get(i).plen == items.get(i).pos))
  val witnessGarbageTail = not(ITEMS.exists(i => items.get(i).plen > items.get(i).pos and items.get(i).st == ICopying and not(items.get(i).active)))
}
