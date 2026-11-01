"""Shared helpers for X32-Edit curve extraction (X007).

Runs X32-Edit 4.4.1's own curve/coefficient code (arm64 slice) inside the Unicorn harness
`tools/schema-extract/x32emu.py`; X32-Edit is never executed natively, debugged or modified on disk.
Dev-only tooling (Unicorn is GPL): never part of `make dist`.

Pattern forked from wing-simulator tools/curve-extract/curvelib.py @ 957b406 (wrap the import hook
instead of editing the harness).
"""
import math
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "schema-extract"))
import x32emu  # noqa: E402

from unicorn.arm64_const import UC_ARM64_REG_D0, UC_ARM64_REG_S0  # noqa: E402
from unicorn import UC_HOOK_CODE  # noqa: E402

def _default_app():
    """fixtures/ is not committed: look in this checkout, then in the main checkout of a worktree."""
    cands = [os.path.join(HERE, "..", "..", "fixtures", "extracted", "X32-Edit.app")]
    try:
        import subprocess
        common = subprocess.run(["git", "-C", HERE, "rev-parse", "--git-common-dir"], capture_output=True,
                                text=True).stdout.strip()
        if common:
            cands.append(os.path.join(os.path.dirname(os.path.abspath(os.path.join(HERE, common))), "fixtures",
                                      "extracted", "X32-Edit.app"))
    except OSError:
        pass
    for c in cands:
        if os.path.exists(c):
            return os.path.normpath(c)
    return cands[0]


DEFAULT_APP = _default_app()

# ---------------------------------------------------------------- symbols (X32-Edit 4.4.1 arm64)
S_EQHELPER = "__Z8eqHelperPdifffi"                       # eqHelper(double*, int, float, float, float, int)
S_SETCOEFFS = "__ZN8CeqCurve9setCoeffsEiiifff"           # CeqCurve::setCoeffs(int,int,int,float,float,float)
S_SETHPF = "__ZN8CeqCurve12setHpfCoeffsEiif"             # CeqCurve::setHpfCoeffs(int,int,float)
S_PAINT_EQ = "__ZN8CeqCurve5paintERN4juce8GraphicsE"     # CeqCurve::paint(juce::Graphics&)
S_GETFLOAT = "__ZN6Cparam8getFloatEv"
S_SETFLOAT = "__ZN6Cparam8setFloatEf"
S_GETSTRING = "__ZN6Cparam9getStringEPc"


def app_binary(app):
    if app.endswith(".app"):
        return os.path.join(app, "Contents", "MacOS", "X32-Edit")
    return app


class CurveEmu(x32emu.Emu):
    """x32emu.Emu plus the libm entry points the curve code needs (tan, tanf, log10f...)."""

    EXTRA = {
        "tan": (math.tan, False), "tanf": (math.tan, True),
        "sqrt": (math.sqrt, False), "sqrtf": (math.sqrt, True),
        "log10f": (math.log10, True), "log2f": (math.log2, True),
    }

    def __init__(self, app=DEFAULT_APP):
        super().__init__(app_binary(app))
        self.sha256 = __import__("hashlib").sha256(open(app_binary(app), "rb").read()).hexdigest()
        self.code_hooks = {}

    def _trap_hook(self, uc, addr, size, data):
        name = self.addr_imp.get(addr)
        if name and name[1:] in self.EXTRA:
            fn, single = self.EXTRA[name[1:]]
            try:
                self._fret(fn(self._farg(0, single)), single)
            except (ValueError, OverflowError):
                self._fret(float("nan"), single)
            return
        super()._trap_hook(uc, addr, size, data)

    # -------------------------------------------------------------- function patching
    def stub(self, addr, ret=None):
        """Replace the function at addr with `ret` (in emulator memory only)."""
        if isinstance(addr, str):
            addr = self.sym[addr]
        code = b""
        if ret is not None:  # movz x0, #ret
            code += struct.pack("<I", 0xD2800000 | ((ret & 0xFFFF) << 5))
        code += x32emu.RET
        self.uc.mem_write(addr, code)
        self.uc.ctl_remove_cache(addr, addr + len(code))

    def hook_at(self, addr, fn):
        """Call fn(emu) when execution reaches addr (fn may set registers; function still runs)."""
        if isinstance(addr, str):
            addr = self.sym[addr]
        self.uc.hook_add(UC_HOOK_CODE, lambda uc, a, s, d: fn(self), begin=addr, end=addr)

    # -------------------------------------------------------------- float helpers
    def sreg(self, i):
        return struct.unpack("<f", struct.pack("<I", self.r(UC_ARM64_REG_S0 + i) & 0xFFFFFFFF))[0]

    def call_f(self, func, *args, fargs=()):
        """Call with float32 args in s0..s7 (x32emu.call passes doubles in d-regs)."""
        if isinstance(func, str):
            func = self.sym[func]
        # Write each float32 into the low 32 bits of d_i (upper bits zero): that is s_i.
        for i, f in enumerate(fargs):
            self.w(UC_ARM64_REG_D0 + i, struct.unpack("<I", struct.pack("<f", f))[0])
        return self.call(func, *args)

    def f64s(self, addr, n):
        return list(struct.unpack(f"<{n}d", self.rd(addr, 8 * n)))


def f32(x):
    return struct.unpack("<f", struct.pack("<f", x))[0]
