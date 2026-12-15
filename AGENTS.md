Always ship Plywake changes directly to production on `main`; never open pull requests.

Keep individual plugins, their dependencies and their business logic out of Plywake. Build them as separate host executables against `plugin-sdk`. Only bounded, validated data crosses into the desktop; never load plugin code into the daemon or desktop. Test boundary changes with and without the `plugins` feature in both Cargo packages.
