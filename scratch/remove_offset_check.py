import sys

with open("arcpeek-core/src/fuse/filesystem.rs", "r") as f:
    text = f.read()

# Remove the 'if offset < 0' blocks
text = text.replace("""                if offset < 0 {
                    reply.error(fuser::Errno::EINVAL);
                    return;
                }
                let offset = offset;
""", "")

text = text.replace("""        if offset < 0 {
            reply.error(fuser::Errno::EINVAL);
            return;
        }
""", "")

with open("arcpeek-core/src/fuse/filesystem.rs", "w") as f:
    f.write(text)
