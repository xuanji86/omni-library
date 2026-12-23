//! Omni Library CLI and MCP stdio entry point.
mod backend;
mod mcp;
mod tools;

use backend::Backend;
use omni_core::Result;
use serde_json::json;
use std::{env, path::PathBuf};
use tools::{Library, TOOLS};

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}

fn run() -> Result<()> {
    let mut args = env::args().skip(1).peekable();
    let mut home = None;
    let mut server = None;
    let mut read_only = false;
    let mut space = None;
    let cmd = loop {
        let Some(arg) = args.next() else {
            break "help".to_owned();
        };
        match arg.as_str() {
            "-V" | "--version" => {
                println!("omni {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "-h" | "--help" => break "help".into(),
            "--read-only" => read_only = true,
            "--home" => home = Some(PathBuf::from(args.next().ok_or("缺少 --home 目录")?)),
            "--server" => server = Some(args.next().ok_or("缺少 --server 地址")?),
            "--space" => space = Some(args.next().ok_or("缺少 --space ID")?),
            _ => break arg.replace('-', "_"),
        }
    };
    if cmd == "help" || args.peek().is_some_and(|arg| arg == "--help") {
        let name = if cmd == "help" {
            args.next().map(|s| s.replace('-', "_"))
        } else {
            Some(cmd)
        };
        if let Some(name) = name {
            let spec = TOOLS.iter().find(|t| t.name == name).ok_or("未知命令")?;
            println!("{}", serde_json::to_string_pretty(&spec.schema())?);
        } else {
            println!("omni [--home DIR | --server URL] [--space ID] [--read-only] COMMAND [--key value ... | --json OBJECT]\n  init    Create a new empty library with --home\n  mcp     Serve MCP on stdio (file imports are CLI-only)\n  help COMMAND    Show parameters and types\nRemote authentication: OMNI_TOKEN_FILE or OMNI_TOKEN");
            for t in TOOLS {
                println!("  {:18} {}", t.name.replace('_', "-"), t.description)
            }
        }
        return Ok(());
    }
    if server.is_some() && home.is_some() {
        return Err("--home 与 --server 不可同时使用".into());
    }
    if cmd == "init" && (home.is_none() || read_only || space.is_some() || args.peek().is_some()) {
        return Err("使用 omni --home 空目录 init".into());
    }
    if cmd == "mcp" && (space.is_some() || args.peek().is_some()) {
        return Err("mcp 不接受命令参数，请在工具调用中指定 space".into());
    }
    if cmd == "mcp" {
        mcp::check_access()?;
    }
    let backend = if let Some(url) = server {
        Backend::remote(&url)?
    } else {
        Backend::local(
            &home.map(Ok).unwrap_or_else(backend::default_home)?,
            cmd == "init",
        )?
    };
    let library = Library {
        backend,
        read_only,
        mcp: cmd == "mcp",
    };
    if cmd == "mcp" {
        return mcp::serve(library);
    }
    let name = if cmd == "init" {
        "shelves"
    } else {
        cmd.as_str()
    };
    let tool = TOOLS
        .iter()
        .find(|t| t.name == name)
        .ok_or("未知命令，使用 omni help 查看命令")?;
    let mut input = json!({});
    if args.peek().is_some_and(|s| s == "--json") {
        args.next();
        input = serde_json::from_str(&args.next().ok_or("缺少 JSON 参数")?)?;
        if !input.is_object() || args.next().is_some() {
            return Err("--json 仅接受一个对象".into());
        }
    } else {
        while let Some(key) = args.next() {
            let key = key
                .strip_prefix("--")
                .ok_or("参数格式为 --字段 值")?
                .replace('-', "_");
            if input.get(&key).is_some() {
                return Err(format!("重复参数 {key}").into());
            }
            input[&key] = tool.flag(&key, &args.next().ok_or("缺少参数值")?)?;
        }
    }
    if let Some(space) = space {
        if input.get("space").is_some() {
            return Err("重复参数 space".into());
        }
        input["space"] = json!(space)
    }
    let result = library.call(name, input)?;
    println!(
        "{}",
        if result.is_null() {
            json!({"ok":true})
        } else {
            result
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests;
