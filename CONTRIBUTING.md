# Contributing to Arcpeek

First off, thanks for taking the time to contribute! 🎉

## How to Contribute

1. **Fork the Repository**: Start by forking the repository to your own GitHub account.
2. **Clone the Repo**: Clone your fork to your local machine.
3. **Create a Branch**: Create a branch for your feature or bug fix (`git checkout -b feature/your-feature-name`).

## Development Setup

To build and test arcpeek locally:

1. Ensure you have Rust installed (via rustup).
2. Install FUSE dependencies on your system (e.g., `libfuse-dev` on Debian/Ubuntu).
3. Run the tests:
   ```bash
   cargo test --all-features
   ```
4. Check formatting and lints before submitting:
   ```bash
   cargo fmt
   cargo clippy --all-targets --all-features -- -D warnings
   ```

## Pull Request Process

1. Ensure any new features are covered by tests.
2. Ensure your code conforms to the project formatting and passes all lints.
3. Submit the PR with a clear and descriptive title and description.

By contributing to this project, you agree that your contributions will be licensed under its MIT license.
