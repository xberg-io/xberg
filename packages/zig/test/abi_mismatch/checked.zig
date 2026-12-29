const xberg = @import("xberg");

pub fn main() !void {
    xberg.checkAbiVersion() catch |err| switch (err) {
        error.AbiVersionMismatch => return,
    };
    return error.WrongAbiAccepted;
}
