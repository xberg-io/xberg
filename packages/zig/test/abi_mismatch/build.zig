const std = @import("std");

pub fn build(b: *std.Build) void {
    const source = b.option([]const u8, "source", "Absolute path to the generated Zig binding") orelse
        @panic("missing -Dsource");
    const include = b.option([]const u8, "include", "Absolute path to the C header directory") orelse
        @panic("missing -Dinclude");
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const translate_c = b.addTranslateC(.{
        .root_source_file = .{ .cwd_relative = b.pathJoin(&.{ include, "xberg.h" }) },
        .target = target,
        .optimize = optimize,
    });
    translate_c.addIncludePath(.{ .cwd_relative = include });

    const wrapper = b.createModule(.{
        .root_source_file = .{ .cwd_relative = source },
        .target = target,
        .optimize = optimize,
        .link_libc = true,
    });
    wrapper.addImport("c", translate_c.createModule());

    for ([_][]const u8{ "checked", "automatic" }) |name| {
        const smoke = b.createModule(.{
            .root_source_file = b.path(b.fmt("{s}.zig", .{name})),
            .target = target,
            .optimize = optimize,
            .link_libc = true,
        });
        smoke.addImport("xberg", wrapper);
        smoke.addIncludePath(.{ .cwd_relative = include });
        smoke.addCSourceFile(.{ .file = b.path("wrong_abi.c") });
        b.installArtifact(b.addExecutable(.{ .name = name, .root_module = smoke }));
    }
}
