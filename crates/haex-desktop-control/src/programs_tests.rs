use super::*;

fn entry(names: &str, command: &str) -> String {
    format!("[Desktop Entry]\nType=Application\n{names}\nExec={command}\n")
}

fn program(text: &str) -> Program {
    read(text).expect("an entry a menu shows")
}

#[test]
fn an_entry_is_read_with_all_its_names() {
    let text = "# comment\n[Desktop Entry]\nName[de]=Dateien\nName=Files\nType=Application\n\
        Exec=\"/opt/my files/run\" --new-window %U --sum=100%%\nPath=/opt\n[Desktop Action new]\nName=New\nExec=other\n";
    let program = program(text);
    assert_eq!(program.names, ["Files", "Dateien"]);
    assert_eq!(
        program.command,
        ["/opt/my files/run", "--new-window", "--sum=100%"]
    );
    assert_eq!(program.directory.as_deref(), Some("/opt"));
}

#[test]
fn what_a_menu_does_not_show_is_not_opened() {
    for line in [
        "NoDisplay=true",
        "Hidden=true",
        "Terminal=true",
        "Type=Link",
    ] {
        let text = format!("{}{line}\n", entry("Name=A", "a"));
        assert_eq!(read(&text), None, "{line}");
    }
    assert_eq!(read("[Desktop Entry]\nName=A\nType=Application\n"), None);
    assert_eq!(read(&entry("Name=A", "\"never closed")), None);
}

#[test]
fn escapes_are_undone_once_for_the_value_and_once_in_quotes() {
    let program = program(&entry("Name=A", r#"run "a \\"b\\" \\$c" d\se"#));
    assert_eq!(program.command, ["run", r#"a "b" $c"#, "d", "e"]);
}

#[test]
fn a_program_is_found_by_its_name_and_only_if_it_is_the_one() {
    let programs = [
        program(&entry("Name=Files\nName[de]=Dateien", "files")),
        program(&entry("Name=Text Editor", "edit")),
        program(&entry("Name=Image Editor", "paint")),
        program(&entry("Name=Image Editor", "paint")),
    ];
    let found = |name: &str| find(&programs, name).map(|program| program.command.join(" "));
    assert_eq!(found("dateien"), Ok("files".into()));
    assert_eq!(found("Image"), Ok("paint".into()));
    let several = Error::ProgramNotFound {
        name: "editor".into(),
        matches: vec!["Text Editor".into(), "Image Editor".into()],
    };
    assert_eq!(found("editor"), Err(several));
    for name in ["Calculator", "", " "] {
        let none = Error::ProgramNotFound {
            name: name.into(),
            matches: Vec::new(),
        };
        assert_eq!(found(name), Err(none), "{name:?}");
    }
}

#[test]
fn an_own_entry_hides_the_one_of_the_system() {
    let folder = tempfile::tempdir().expect("a directory");
    let (own, system) = (folder.path().join("own"), folder.path().join("system"));
    fs::create_dir_all(own.join("kde")).expect("a directory");
    fs::create_dir_all(&system).expect("a directory");
    let write = |path: PathBuf, text: String| fs::write(path, text).expect("a file");
    write(own.join("a.desktop"), entry("Name=Mine", "mine"));
    write(own.join("b.desktop"), entry("Name=B\nHidden=true", "b"));
    write(own.join("kde/c.desktop"), entry("Name=C", "own-c"));
    write(system.join("a.desktop"), entry("Name=A", "a"));
    write(system.join("b.desktop"), entry("Name=B", "b"));
    write(system.join("kde-c.desktop"), entry("Name=C", "c"));
    let programs = installed(&[own, system, folder.path().join("missing")]);
    let commands: Vec<_> = programs
        .iter()
        .map(|program| program.command.join(" "))
        .collect();
    assert_eq!(commands, ["mine", "own-c"]);
}
