# AudioSync Mux: replace and sync movie audio without re-encoding

![AudioSync Mux main window with the movie preview on top and two audio waveform layers on the timeline](assets/screenshot.png)

AudioSync Mux is a free desktop app for Windows and Linux that lets you put a different audio track into a movie, line it up on a timeline, and save the result without rendering the video again. It was made by Hendel, who needed a fast way to add a dubbed language to long movies and got tired of waiting hours for a video editor to render two or three hours of footage.

A normal editor decodes and encodes every frame, even when you only want to change the sound. AudioSync Mux copies the video and the audio into the new file as they are. Nothing is recompressed, so the picture keeps its full quality and a three hour 4K movie is saved in seconds, as fast as your disk can write.

## Download and run

Go to the Releases page of this repository, download the zip for Windows or the tar.gz for Linux, and extract it anywhere, even on a USB drive. The folder already includes the FFmpeg tools it needs inside a folder called bin, so there is nothing to install and no library to add to your system.

On Windows, open audiosync-mux.exe. On Linux, run the file called audiosync-mux from the extracted folder.

If you would rather build it yourself, install Rust and run cargo build --release in the project folder. The scripts in the scripts folder, package_portable_linux.sh and package_portable_windows.ps1, build the full portable folder with FFmpeg included.

## What it does

The window has the movie preview on top and a timeline at the bottom with two audio layers drawn as waveforms. The blue layer is the original audio of the movie. The orange layer is the new audio you want to add. Drag a movie and a second file into the window, or use the buttons at the top to pick them from your computer.

It opens MP4, MKV, AVI, MOV, WebM, TS and M2TS files, many audio formats such as AC3, DTS, FLAC, AAC and MP3, and even DVD and Blu-ray ISO images. The ISO is read straight from the file, so you do not have to mount it or extract anything first.

Move the red marker on the timeline and the picture follows right away. Press the space bar to play and pause, use the left and right arrow keys to jump a few seconds, and hold Ctrl with the arrows to move one frame at a time. Hover the mouse over the preview to see the play, rewind and forward buttons, which hide again when the mouse leaves. The Follow Playhead button keeps the timeline scrolling with the marker until you touch the timeline yourself.

To line up the sound, drag the orange block left or right until the waveforms match, use the small buttons for 10 and 100 millisecond steps, or press Auto-Sync. Auto-Sync is built for dubbed movies. It ignores the voices and compares the explosions, music hits and sound effects that both languages share, and it finds the offset to within a few milliseconds. You can mute a layer to test it, delete the original audio, or keep both audios in the final file so you can choose the language on your TV. The language button in the top right corner switches the app between English and Portuguese, and English is the default.

## Example: add a dubbed language to a long movie

Say you have a three hour movie in 4K with English sound only, and a smaller file of the same movie with a Portuguese dub. Drag the 4K movie into the window, then drag the dubbed file onto the orange layer. Wait a moment while the waveforms load and press Auto-Sync. Press the space bar and listen to a few scenes to check that the voices match the mouths.

If you only want the dub, press Delete on the blue layer. If you want both languages, leave both layers active. Choose where to save the file, pick MKV because it accepts almost every codec, and press Export. The new file is ready in seconds with the original picture untouched.

## Example: let an AI do it for you

Everything you can do with the mouse can also be done through a small web API that the app opens on your own computer, at port 7842. Start the app normally, or run audiosync-mux --headless to start it without a window, and any script or AI assistant can load the movies, ask for the automatic sync, delete the old audio and start the export without anyone clicking.

You can tell an assistant something like this: use the AudioSync Mux API at http://127.0.0.1:7842, load this movie and this dub, sync them, remove the original audio and save the result as an MKV file. The instructions for the assistant are written in the source code and are also served by the app itself at /api/ai-instructions. The full list of endpoints and a short explanation of how the app works are in [DOCUMENTATION.md](DOCUMENTATION.md), and a copy and paste guide for assistants is in [AI_API_GUIDE.md](AI_API_GUIDE.md).

## Keywords

Replace movie audio without re-encoding, add dubbed audio to a video, sync audio track with video, lossless audio swap for MKV and MP4, portable audio sync tool for Windows and Linux, multiple audio tracks muxing, audio delay fix, remux with FFmpeg, REST API video tool.

## About

AudioSync Mux was made by Hendel. It is written in Rust, uses FFmpeg for the media work, and runs on Windows and Linux. The project is free and open source under the GNU General Public License v3.0, which means anyone can use, study and modify it, and any fork or modified version must also stay free and open source under the same license.
