// Decompiles functions of the exe by address, without analysing the whole program first.
// Arguments: the output file, then addresses (hex, as RVAs).
import java.io.PrintWriter;

import ghidra.app.cmd.disassemble.DisassembleCommand;
import ghidra.app.cmd.function.CreateFunctionCmd;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.decompiler.DecompileResults;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;

public class Decompile extends GhidraScript {
    @Override
    public void run() throws Exception {
        String[] args = getScriptArgs();
        DecompInterface decompiler = new DecompInterface();
        decompiler.openProgram(currentProgram);
        try (PrintWriter out = new PrintWriter(args[0])) {
            for (int i = 1; i < args.length; i++) {
                if (args[i].startsWith("-")) {
                    removeFunctionAt(currentProgram.getImageBase().add(Long.parseLong(args[i].substring(1), 16)));
                    continue;
                }
                long rva = Long.parseLong(args[i].replace("0x", ""), 16);
                Address address = currentProgram.getImageBase().add(rva);
                new DisassembleCommand(address, null, true).applyTo(currentProgram, monitor);
                Function function = getFunctionAt(address);
                if (function == null) {
                    new CreateFunctionCmd(address).applyTo(currentProgram, monitor);
                    function = getFunctionAt(address);
                }
                if (function == null) {
                    out.println("// no function at " + address);
                    continue;
                }
                DecompileResults results = decompiler.decompileFunction(function, 120, monitor);
                out.println("// ---- rva 0x" + Long.toHexString(rva));
                out.println(results.decompileCompleted() ? results.getDecompiledFunction().getC() : "// failed: " + results.getErrorMessage());
            }
        }
    }
}
