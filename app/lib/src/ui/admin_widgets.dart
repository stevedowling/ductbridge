import 'package:material_ui/material_ui.dart';

import '../state/admin.dart';

/// Shows [child] once ductbridge's settings can be used (logged in, or no
/// login on ductbridge); otherwise says why, with a way to log in.
class AdminGate extends StatefulWidget {
  const AdminGate({super.key, required this.admin, required this.child});

  final DuctbridgeAdmin admin;
  final Widget child;

  @override
  State<AdminGate> createState() => _AdminGateState();
}

class _AdminGateState extends State<AdminGate> {
  @override
  void initState() {
    super.initState();
    if (widget.admin.auth == AdminAuth.unknown ||
        widget.admin.auth == AdminAuth.loggedOut ||
        widget.admin.auth == AdminAuth.failed) {
      widget.admin.check();
    }
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.admin,
      builder: (context, _) {
        final a = widget.admin;
        if (a.ready) return widget.child;
        if (a.auth == AdminAuth.unknown && a.message == null) {
          return const Center(child: CircularProgressIndicator());
        }
        return LoginPrompt(admin: a);
      },
    );
  }
}

/// "Log in to ductbridge to change this", with the reason and a button.
class LoginPrompt extends StatelessWidget {
  const LoginPrompt({super.key, required this.admin});

  final DuctbridgeAdmin admin;

  @override
  Widget build(BuildContext context) {
    final text = Theme.of(context).textTheme;
    final setup = admin.auth == AdminAuth.setup;
    final broken = admin.auth == AdminAuth.broken;
    final failed = admin.auth == AdminAuth.failed;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(failed ? Icons.cloud_off : Icons.lock_outline, size: 48),
            const SizedBox(height: 16),
            Text(
              failed
                  ? 'Cannot reach ductbridge'
                  : setup || broken
                  ? 'ductbridge login needed'
                  : needLoginText,
              style: text.titleMedium,
              textAlign: TextAlign.center,
            ),
            if (admin.message != null) ...[
              const SizedBox(height: 8),
              Text(admin.message!, textAlign: TextAlign.center),
            ],
            const SizedBox(height: 16),
            if (failed)
              FilledButton(
                onPressed: admin.check,
                child: const Text('Try again'),
              )
            else if (!setup && !broken)
              FilledButton(
                onPressed: () => Navigator.of(context).push(
                  MaterialPageRoute<void>(
                    builder: (_) => LoginScreen(admin: admin),
                  ),
                ),
                child: const Text('Log in'),
              )
            else
              OutlinedButton(
                onPressed: admin.check,
                child: const Text('Check again'),
              ),
          ],
        ),
      ),
    );
  }
}

/// Settings → ductbridge login.
class LoginScreen extends StatefulWidget {
  const LoginScreen({super.key, required this.admin});

  final DuctbridgeAdmin admin;

  @override
  State<LoginScreen> createState() => _LoginScreenState();
}

class _LoginScreenState extends State<LoginScreen> {
  late final _user = TextEditingController(text: widget.admin.lastUser ?? '');
  final _password = TextEditingController();
  String? _error;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    widget.admin.check();
  }

  @override
  void dispose() {
    _user.dispose();
    _password.dispose();
    super.dispose();
  }

  Future<void> _logIn() async {
    // Enter in the password field as well as the button: one at a time.
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    final e = await widget.admin.logIn(_user.text.trim(), _password.text);
    if (!mounted) return;
    setState(() {
      _busy = false;
      _error = e;
    });
    if (e == null) Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('ductbridge login')),
      body: ListenableBuilder(
        listenable: widget.admin,
        builder: (context, _) {
          final a = widget.admin;
          return ListView(
            padding: const EdgeInsets.all(16),
            children: [
              Text(switch (a.auth) {
                AdminAuth.ok =>
                  'Logged in${a.user == null ? '' : ' as ${a.user}'}.',
                AdminAuth.off =>
                  'ductbridge has no login (web_auth = off): its settings '
                      'are open to anyone on the network.',
                AdminAuth.setup || AdminAuth.broken => a.message ?? '',
                _ =>
                  'The same username and password as ductbridge\'s web app. '
                      'They are kept in this device\'s keystore.',
              }),
              if (a.auth != AdminAuth.off &&
                  a.auth != AdminAuth.setup &&
                  a.auth != AdminAuth.broken) ...[
                const SizedBox(height: 16),
                TextField(
                  controller: _user,
                  decoration: const InputDecoration(labelText: 'Username'),
                  autocorrect: false,
                  textInputAction: TextInputAction.next,
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: _password,
                  decoration: InputDecoration(
                    labelText: 'Password',
                    errorText: _error,
                    errorMaxLines: 3,
                  ),
                  obscureText: true,
                  onSubmitted: (_) => _logIn(),
                ),
                const SizedBox(height: 16),
                FilledButton(
                  onPressed: _busy ? null : _logIn,
                  child: Text(_busy ? 'Logging in…' : 'Log in'),
                ),
              ],
              if (a.user != null) ...[
                const SizedBox(height: 8),
                TextButton(
                  onPressed: () async {
                    final e = await a.logOut();
                    if (!context.mounted) return;
                    setState(() => _error = e);
                  },
                  child: const Text('Forget the login on this device'),
                ),
              ],
            ],
          );
        },
      ),
    );
  }
}

/// Shows ductbridge's error text (or a failure) as a snack bar.
void showError(BuildContext context, Object e) {
  if (!context.mounted) return;
  ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text('$e')));
}
