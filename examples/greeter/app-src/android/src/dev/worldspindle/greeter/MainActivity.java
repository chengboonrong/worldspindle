package dev.worldspindle.greeter;

import android.app.Activity;
import android.os.Bundle;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;

/** Test fixture: type a name, press Greet, read the greeting. */
public class MainActivity extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(48, 160, 48, 48);
        EditText name = new EditText(this);
        name.setId(R.id.name);
        name.setHint("Name");
        name.setSingleLine(true);
        Button greet = new Button(this);
        greet.setId(R.id.greet);
        greet.setText("Greet");
        TextView greeting = new TextView(this);
        greeting.setId(R.id.greeting);
        greeting.setTextSize(24);
        greet.setOnClickListener(v -> greeting.setText("Hello, " + name.getText()));
        root.addView(name);
        root.addView(greet);
        root.addView(greeting);
        setContentView(root);
    }
}
