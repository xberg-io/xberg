# Screenshot with pale text (#5203)

`code-editor.png` is written by the checked-in `code_editor.py`
(`python3 code_editor.py code-editor.png`) (SHA-256
`5c97edacb273f437ef41bd086d36d2005910beba921217ac90b5e2276fa2ff6c`).
It shows 15 lines of code in an editor at 96 DPI: the code is black and the comments are
pale gray on a white page. One threshold for the whole picture turns the comments white,
so the text of six lines was lost. The two screenshots attached to
`email/unicode.msg` of the public corpus lose their pale text in the same way.

The text is made up for this fixture. The font is Liberation Mono (SIL Open Font License).
The script needs Python 3, Pillow and the Liberation fonts.
